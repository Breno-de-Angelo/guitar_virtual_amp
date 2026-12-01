//! Tone from a recording: finds settings of the app's own pedals that make
//! a dry guitar sound like a target recording (a separated guitar stem, no
//! DI). Design and literature: `docs/papers/tone-estimation/` (Part III).
//!
//! The estimate is analysis by synthesis with the real chain as the forward
//! model:
//! 1. a dry signal for the target's notes: the user's DI when it exists, or
//!    the transcribed notes played by a plucked-string model ([`pluck`]);
//! 2. the factory presets as a baseline and starting points;
//! 3. a gradient-free search ([`cmaes`]) over a template chain
//!    ([`template`]: input level, compressor, distortion, amp, delay,
//!    reverb; the delay time measured first by [`analysis`]), one run per
//!    amp voicing, rendering through `backend::offline::render_at`
//!    and scoring with a distance that forgives a smooth EQ
//!    ([`features`]);
//! 4. for a stand-in, check whether a reverb of the fitted strength could
//!    decay into the recording's quiet bands ([`ambience`]); lower its mix or
//!    omit it if not. Fit a minimum-phase cabinet to the surviving pedals'
//!    mean band amplitudes; leave the exact-DI fit and the independent
//!    preset + match comparator on their original mean-dB match.
//!
//! Blocking and CPU-heavy: call it from a worker thread. The transcription
//! pipeline's tone stage runs it; `eval_tone` (ignored test) measures it.

mod ambience;
pub mod analysis;
pub mod cmaes;
pub mod features;
pub mod matching;
pub mod pluck;
pub mod sampler;
pub mod template;

#[cfg(test)]
mod eval;
#[cfg(test)]
mod eval_cabinet;
#[cfg(test)]
mod eval_pair;
#[cfg(test)]
mod structure;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn played_level_leaves_out_silence_around_the_playing() {
        let rate = 48_000u32;
        let tone = |n: usize, a: f32| -> Vec<f32> {
            (0..n).map(|i| a * (i as f32 * 0.05).sin()).collect()
        };
        let noise: Vec<f32> = (0..rate as usize * 5).map(|i| 1e-4 * ((i * 7919 % 13) as f32 - 6.0)).collect();
        let playing = tone(rate as usize * 10, 0.01);
        let mut x = noise.clone();
        x.extend(&playing);
        x.extend(&noise);
        let level = played_level(&x, rate);
        let expected = rms(&playing);
        assert!((20.0 * (level / expected).log10()).abs() < 0.5, "{level} vs {expected}");
        // -44 dBFS playing needs about +24 dB to reach -20 dBFS.
        assert!((gain_to_reference_db(10f32.powf(-44.0 / 20.0)) - 24.0).abs() < 0.01);
    }

    #[test]
    fn stand_in_refines_only_the_search_and_keeps_the_returned_chain_in_sync() {
        // Short broadband bursts separated by genuine silence. Zero CMA generations
        // holds all three voicings to their nonzero neutral reverb setting.
        let mut rng = cmaes::Rng::new(13);
        let mut x = vec![0.0; RENDER_RATE as usize * 2];
        for start in [3000, 20000, 34000, 58000, 81000] {
            for sample in &mut x[start..start + 1800] {
                *sample = 0.1 * rng.normal() as f32;
            }
        }
        let opts = Options { max_secs: 2.0, generations: 0, threads: 1, ..Options::default() };
        let exact = estimate(&x, &x, &opts);
        let proxy = fit(&x, &x, &opts, DrySource::StandIn);
        assert_eq!(proxy.preset.pedals, exact.preset.pedals);
        assert_eq!(proxy.preset.eq_db, exact.preset.eq_db);
        assert_eq!(proxy.excerpt, exact.excerpt);
        assert_eq!(proxy.best.pedals, proxy.settings.pedals());
        assert!(exact.best.pedals.iter().any(|p| matches!(p.description, PedalDescription::Reverb(_))));
        let mut without_room = exact.best.pedals.clone();
        without_room.retain(|p| !matches!(p.description, PedalDescription::Reverb(_)));
        assert_eq!(proxy.best.pedals, without_room);
        let target = Target::new(&x, RENDER_RATE);
        let paired_render = render_at(exact.best.pedals, &x, exact.best.level);
        assert_eq!(exact.best.eq_db, target.compare(&paired_render).eq_db);
        let render = render_at(proxy.best.pedals, &x, proxy.best.level);
        assert_eq!(proxy.best.eq_db, target.final_match_eq(&render).0);
        assert_eq!(proxy.best.distance, target.compare(&render).distance);
    }

    #[test]
    fn the_saved_chain_plays_like_the_estimate_at_the_reference_level() {
        // A chain whose drive depends on level: the live chain (input at the
        // reference level, gain stage first) must match the estimate.
        let settings = {
            let mut s = Settings::start(AmpVoicing::Lead);
            s.x[template::LEVEL] = template::PARAMS[template::LEVEL].unit(0.3);
            s.x[template::COMP_AMOUNT] = 0.0;
            s.x[template::REVERB_MIX] = 0.0;
            s.x[template::DELAY_MIX] = 0.0;
            s
        };
        let c = Candidate {
            label: "search".into(),
            pedals: settings.pedals(),
            level: settings.level(),
            distance: 0.0,
            eq_db: vec![],
            eq_hz: vec![],
        };
        let dry: Vec<f32> = (0..48_000)
            .map(|i| (std::f32::consts::TAU * 110.0 * i as f32 / 48_000.0).sin() * (1.0 - i as f32 / 48_000.0))
            .collect();
        let estimate = render_at(c.pedals.clone(), &dry, c.level);
        let mut live = c.chain_with_ir("/nonexistent.wav");
        live.pop(); // the Cabinet with a missing IR is a pass-through anyway
        assert!(matches!(live[0].description, PedalDescription::Compressor(_)));
        let played = render_at(live, &dry, REFERENCE_LEVEL);
        let err: f32 = estimate.iter().zip(&played).map(|(a, b)| (a - b).abs()).sum::<f32>() / dry.len() as f32;
        assert!(err < 0.01, "{err}");
    }

    /// Noise through a gentle tilt: brighter by `tilt_db` per octave above
    /// 1 kHz.
    fn tilted_noise(tilt_db: f32) -> Vec<f32> {
        let mut rng = cmaes::Rng::new(5);
        let noise: Vec<f32> = (0..96_000).map(|_| rng.normal() as f32 * 0.1).collect();
        let hz: Vec<f32> = (0..24).map(|i| 60.0 * 1.3f32.powi(i)).collect();
        let db: Vec<f32> = hz.iter().map(|f| tilt_db * (f / 1000.0).log2()).collect();
        matching::convolve(&noise, &matching::ir_from_eq(&db, &hz, RENDER_RATE))
    }

    #[test]
    fn a_measured_colour_is_limited_to_the_reliable_bands() {
        let (flat, bright) = (tilted_noise(0.0), tilted_noise(4.0));
        let c = colour_from_di(&bright, &flat);
        let at = |f: f32| c.hz.iter().zip(&c.db).min_by(|a, b| (a.0 - f).abs().total_cmp(&(b.0 - f).abs())).unwrap();
        // Brighter than the stand-in in the highs, darker in the lows (the
        // colour is centred), flat outside the calibration range.
        assert!(*at(4000.0).1 > at(500.0).1 + 4.0, "{:?}", c.db);
        assert!(c.db.iter().all(|v| v.abs() <= CALIBRATION_DB));
        assert!(c.hz.iter().zip(&c.db).filter(|(f, _)| **f < CALIBRATION_HZ.0 || **f > CALIBRATION_HZ.1).all(|(_, v)| *v == 0.0));
        // Applying it brings the stand-in's colour to the target's.
        let fixed = apply_colour(&flat, &c);
        let before = colour_from_di(&bright, &flat).db.iter().map(|v| v.abs()).sum::<f32>();
        let after = colour_from_di(&bright, &fixed).db.iter().map(|v| v.abs()).sum::<f32>();
        assert!(after < 0.3 * before, "{after} vs {before}");
    }

    #[test]
    fn the_mean_colour_averages_band_by_band() {
        let a = GuitarColour { db: vec![2.0, -4.0], hz: vec![500.0, 2000.0] };
        let b = GuitarColour { db: vec![0.0, 0.0], hz: vec![500.0, 2000.0] };
        assert_eq!(mean_colour(&[a, b]).db, vec![1.0, -2.0]);
        assert_eq!(mean_colour(&[]), GuitarColour::default());
    }
}

use crate::backend::offline::{RENDER_RATE, render_at};
use crate::shared::pedals::{AmpVoicing, CabinetParams, PedalDescription, PedalInstance};
use features::{Comparison, Target};
use template::Settings;

/// Search budget and parallelism.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Longest excerpt analysed, in seconds (the loudest stretch is used).
    pub max_secs: f64,
    pub population: usize,
    pub generations: usize,
    pub threads: usize,
    pub seed: u64,
    /// Floor of the search distance, dB below the loudest band (see
    /// [`features::Target::with_floor`]).
    pub floor_db: f32,
    /// Weight (dB per unit of mean squared z-score) of the preset prior
    /// ([`template::Prior`], fitted on the factory presets) added to the
    /// search distance. 0 = no prior. On separated stems 1 brought the
    /// search from 6.63 to 6.12 dB; 3 was worse elsewhere (`ROADMAP.md`).
    pub prior_weight: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_secs: 12.0,
            population: 16,
            generations: 30,
            threads: std::thread::available_parallelism().map_or(4, |n| n.get()),
            seed: 1,
            floor_db: features::FLOOR_DB,
            prior_weight: 1.0,
        }
    }
}

/// A chain plus the matching IR that goes after it.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// What it is: a factory preset name or "search".
    pub label: String,
    pub pedals: Vec<PedalInstance>,
    /// RMS level the dry signal was played at.
    pub level: f32,
    /// Distance to the target (dB, EQ forgiven).
    pub distance: f32,
    pub eq_db: Vec<f32>,
    pub eq_hz: Vec<f32>,
}

impl Candidate {
    /// The matching filter as an impulse response at [`RENDER_RATE`].
    pub fn ir(&self) -> Vec<f32> {
        matching::ir_from_eq(&self.eq_db, &self.eq_hz, RENDER_RATE)
    }

    /// The full chain for a preset: a clean gain stage first when the
    /// estimate plays the guitar hotter or softer than the live reference
    /// level (a DI at -20 dBFS RMS, as [`crate::backend::offline::render`]
    /// assumes), then the pedals, then the matching IR (written at
    /// `ir_path`) in a Cabinet pedal.
    pub fn chain_with_ir(&self, ir_path: &str) -> Vec<PedalInstance> {
        let mut chain = Vec::new();
        let gain = self.level / REFERENCE_LEVEL;
        if (20.0 * gain.log10()).abs() > 1.0 {
            // A compressor at ratio 1 is a clean gain: makeup only.
            chain.push(PedalInstance {
                enabled: true,
                description: PedalDescription::Compressor(crate::shared::pedals::CompressorParams {
                    threshold: 1.0,
                    ratio: 1.0,
                    attack_ms: 10.0,
                    release_ms: 100.0,
                    makeup_gain: gain.clamp(0.0, MAX_INPUT_GAIN),
                }),
            });
        }
        chain.extend(self.pedals.iter().cloned());
        chain.push(PedalInstance {
            enabled: true,
            description: PedalDescription::Cabinet(CabinetParams {
                ir_path: Some(ir_path.to_string()),
                mix: 1.0,
                source: None,
            }),
        });
        chain
    }

    /// `dry` through the chain and the matching filter, as the estimate
    /// would sound (without the Cabinet pedal's one-block latency).
    pub fn render(&self, dry: &[f32]) -> Vec<f32> {
        matching::convolve(&render_at(self.pedals.clone(), dry, self.level), &self.ir())
    }
}

/// RMS the live guitar is assumed to have (-20 dBFS), as in
/// `backend::offline::render`.
pub const REFERENCE_LEVEL: f32 = 0.1;
/// Largest input gain the Compressor's makeup knob allows.
const MAX_INPUT_GAIN: f32 = 5.0;

/// Result of [`estimate`].
#[derive(Clone, Debug)]
pub struct Estimate {
    /// The search result.
    pub best: Candidate,
    /// The closest factory preset (the baseline).
    pub preset: Candidate,
    /// Template settings of the search result.
    pub settings: Settings,
    /// Excerpt used, in samples of the input: `start..end`.
    pub excerpt: (usize, usize),
    /// Delay time found in the target (ms) and how clear the echo was.
    pub echo: Option<(f32, f32)>,
    pub evaluations: usize,
}

/// Factory presets that make sense as a static guitar tone (the looper
/// records and replays, the pitch shifter changes the notes).
fn preset_candidates() -> Vec<crate::shared::preset::Preset> {
    // Benchmarks only: GVA_TONE_EXCLUDE_PRESETS="A,B" leaves those factory presets out.
    #[cfg(test)]
    let excluded: Vec<String> = std::env::var("GVA_TONE_EXCLUDE_PRESETS")
        .map(|v| v.split(',').map(|s| s.trim().to_string()).collect())
        .unwrap_or_default();
    #[cfg(not(test))]
    let excluded: Vec<String> = Vec::new();
    crate::shared::factory_presets::factory_presets()
        .into_iter()
        .filter(|p| !excluded.contains(&p.name))
        .filter(|p| {
            !p.pedals.iter().any(|i| {
                matches!(
                    i.description,
                    PedalDescription::Looper(_) | PedalDescription::PitchShift(_)
                )
            })
        })
        .collect()
}

/// Start and end of the `secs`-long window of `x` with the most energy.
pub fn loudest_window(x: &[f32], secs: f64, rate: u32) -> (usize, usize) {
    let len = ((secs * rate as f64) as usize).min(x.len());
    if len == x.len() {
        return (0, len);
    }
    let hop = (rate / 10) as usize;
    let block: Vec<f32> = x
        .chunks(hop)
        .map(|c| c.iter().map(|v| v * v).sum())
        .collect();
    let span = len / hop;
    let mut best = (0, f32::MIN);
    let mut sum: f32 = block[..span.min(block.len())].iter().sum();
    for start in 0..block.len().saturating_sub(span) {
        if sum > best.1 {
            best = (start, sum);
        }
        sum += block[start + span] - block[start];
    }
    let s = best.0 * hop;
    (s, (s + len).min(x.len()))
}

fn compare(target: &Target, pedals: Vec<PedalInstance>, dry: &[f32], level: f32) -> Comparison {
    target.compare(&render_at(pedals, dry, level))
}

/// Fits a paired recording: `dry` is the actual signal sent into the unknown
/// chain (48 kHz mono, aligned with `target`). With transcribed notes instead,
/// use [`estimate_from_notes`] or [`estimate_from_transcription`]: a synthesized
/// input is informative about the notes, but not about their exact decay.
pub fn estimate(target: &[f32], dry: &[f32], opts: &Options) -> Estimate {
    fit(target, dry, opts, DrySource::Recording)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrySource {
    Recording,
    StandIn,
}

fn fit(target: &[f32], dry: &[f32], opts: &Options, source: DrySource) -> Estimate {
    let len = target.len().min(dry.len());
    let (start, end) = loudest_window(&target[..len], opts.max_secs, RENDER_RATE);
    let (target, dry) = (&target[start..end], &dry[start..end]);
    let goal = Target::with_floor(target, RENDER_RATE, opts.floor_db);
    let echo = analysis::echo_delay(target, dry, RENDER_RATE);
    let delay_ms = echo.map(|(ms, _)| ms);

    // Baseline: every factory preset at the default level, in parallel.
    let presets = preset_candidates();
    let level = REFERENCE_LEVEL;
    let mut scored: Vec<Candidate> = std::thread::scope(|s| {
        let handles: Vec<_> = presets
            .iter()
            .map(|p| {
                let goal = &goal;
                s.spawn(move || {
                    let c = compare(goal, p.pedals.clone(), dry, level);
                    Candidate {
                        label: p.name.clone(),
                        pedals: p.pedals.clone(),
                        level,
                        distance: c.distance,
                        eq_db: c.eq_db,
                        eq_hz: c.eq_hz,
                    }
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    scored.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    let preset = scored[0].clone();
    let mut evaluations = scored.len();

    // Search: one CMA-ES run per voicing.
    let prior = template::Prior::fit(&presets.iter().map(|p| p.pedals.clone()).collect::<Vec<_>>());
    let mut best: Option<(Settings, f64)> = None;
    for (k, voicing) in [AmpVoicing::Clean, AmpVoicing::Crunch, AmpVoicing::Lead]
        .into_iter()
        .enumerate()
    {
        let f = |x: &[f64]| -> f64 {
            let s = Settings::new(x.to_vec(), voicing).with_delay(delay_ms);
            compare(&goal, s.pedals(), dry, s.level()).distance as f64
                + opts.prior_weight as f64 * prior.penalty(x)
        };
        let found = cmaes::minimize(
            &f,
            &Settings::start(voicing).x,
            cmaes::Settings {
                population: opts.population,
                generations: opts.generations,
                sigma: 0.3,
                seed: opts.seed.wrapping_add(k as u64),
                threads: opts.threads,
            },
        );
        evaluations += found.evaluations;
        if best.as_ref().is_none_or(|b| found.value < b.1) {
            best = Some((Settings::new(found.x, voicing).with_delay(delay_ms), found.value));
        }
    }
    let (mut settings, _) = best.expect("three voicings searched");
    if source == DrySource::StandIn
        && let Some(room) = settings.pedals().iter().find_map(|p| match p.description {
            PedalDescription::Reverb(r) => Some(r),
            _ => None,
        })
    {
        let mix = ambience::supported_mix(&goal, &room);
        if mix < room.mix {
            settings.x[template::REVERB_MIX] = template::PARAMS[template::REVERB_MIX].unit(mix);
        }
    }
    let pedals = settings.pedals();
    let render = render_at(pedals.clone(), dry, settings.level());
    let comparison = goal.compare(&render);
    // A mean in dB is useful for comparing aligned frames during search, but
    // overweights quiet harmonics and string tails when exported to another DI.
    // Keep the exact-DI fit and factory preset + match comparator unchanged.
    let (eq_db, eq_hz) = match source {
        DrySource::StandIn => goal.final_match_eq(&render),
        DrySource::Recording => (comparison.eq_db, comparison.eq_hz),
    };
    let best = Candidate {
        label: "search".to_string(),
        pedals,
        level: settings.level(),
        distance: comparison.distance,
        eq_db,
        eq_hz,
    };
    Estimate {
        best,
        preset,
        settings,
        excerpt: (start, end),
        echo,
        evaluations,
    }
}

/// Transcribed notes as the stand-in plays them: the note model's mean
/// posterior stands in for the velocity.
fn stand_in_notes(notes: &[NoteEstimate]) -> Vec<pluck::Note> {
    notes
        .iter()
        .map(|n| pluck::Note {
            start: n.start,
            end: n.end,
            pitch: n.pitch,
            velocity: (0.4 + 0.6 * n.amplitude).clamp(0.05, 1.0),
        })
        .collect()
}

/// [`estimate`] for a transcribed guitar part: `audio` at [`RENDER_RATE`],
/// `notes` in seconds of that audio. With the player's `guitar` colour
/// ([`calibrate`]) the stand-in sounds like their guitar, so both the
/// search and the nearest preset are fitted for it.
pub fn estimate_from_transcription(
    audio: &[f32],
    notes: &[NoteEstimate],
    guitar: Option<&GuitarColour>,
    opts: &Options,
) -> Estimate {
    let mut dry = pluck::render(&stand_in_notes(notes), audio.len(), RENDER_RATE);
    if let Some(colour) = guitar {
        dry = apply_colour(&dry, colour);
    }
    fit(audio, &dry, opts, DrySource::StandIn)
}

/// Saves an estimate as two user presets for this song and track, since
/// neither wins reliably on separated stems (see `ROADMAP.md`): the search
/// result ("timbre estimado") and the nearest factory preset with the
/// matching filter. Each matching IR goes to
/// `<data dir>/guitar_virtual_amp/tone_match/`, each preset (chain + a
/// final Cabinet pedal with its IR) to the user preset folder, with
/// `song`/`artist` set so the Tabs page offers them and the tags
/// `timbre-estimado` and `faixa:<track>`. Re-estimating overwrites.
pub fn save_presets(est: &Estimate, title: &str, artist: &str, track: &str) -> Result<Vec<std::path::PathBuf>, String> {
    use crate::shared::preset::{Preset, sanitize_file_stem, save_to_file, user_preset_dir};
    let data = crate::shared::paths::app_data_dir().ok_or("no data folder")?;
    let ir_dir = data.join("tone_match");
    std::fs::create_dir_all(&ir_dir).map_err(|e| e.to_string())?;
    let presets_dir = user_preset_dir().ok_or("no preset folder")?;
    let base = format!("{artist} - {title} - {track}");
    let mut paths = Vec::new();
    for (candidate, label, suffix) in [
        (&est.best, "timbre estimado".to_string(), ""),
        (&est.preset, format!("{} + EQ", est.preset.label), " - preset"),
    ] {
        let stem = sanitize_file_stem(&format!("{base}{suffix}"));
        let ir_path = ir_dir.join(format!("{stem}.wav"));
        matching::write_cabinet_match(&ir_path, candidate.ir(), RENDER_RATE)?;
        let preset = Preset {
            name: format!("{title} - {track} ({label})"),
            author: Some("estimativa automática".into()),
            pedals: candidate.chain_with_ir(&ir_path.to_string_lossy()),
            tags: vec![ESTIMATED_TAG.into(), format!("{TRACK_TAG_PREFIX}{track}")],
            song: Some(title.to_string()).filter(|s| !s.trim().is_empty()),
            artist: Some(artist.to_string()).filter(|s| !s.trim().is_empty()),
        };
        let path = presets_dir.join(format!("{stem}.json"));
        save_to_file(&preset, &path).map_err(|e| e.to_string())?;
        paths.push(path);
    }
    Ok(paths)
}

use crate::shared::tab::tone::{ESTIMATED_TAG, TRACK_TAG_PREFIX};
use crate::transcribe::basic_pitch::NoteEstimate;

/// The colour of a guitar relative to the stand-in dry signal: dB per band
/// centre (Hz), the smoothed long-term spectrum of a DI recording of that
/// guitar minus the stand-in's for the same notes.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GuitarColour {
    pub db: Vec<f32>,
    pub hz: Vec<f32>,
}

/// The player's guitar, measured once by [`calibrate`] and kept in the
/// settings, so tone estimates are fitted for it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GuitarCalibration {
    pub colour: GuitarColour,
    /// Length of the recording it was measured on, in seconds.
    pub seconds: f32,
    /// Notes transcribed in it.
    pub notes: usize,
    /// RMS of the recording while the guitar plays ([`played_level`]), as
    /// it reached the app (an in-app recording includes the input gain set
    /// then). `None` for calibrations saved before it was measured.
    pub level: Option<f32>,
}

/// RMS of a guitar recording from its first to its last played moment:
/// 100 ms frames count as played above the louder of 12 dB over the
/// quietest tenth of the frames (the noise floor) and 40 dB under the
/// loudest twentieth. Leading and trailing silence is left out, pauses in
/// between stay in, which is what [`REFERENCE_LEVEL`] means for a DI.
pub fn played_level(x: &[f32], rate: u32) -> f32 {
    let w = (rate as usize / 10).max(1);
    let frames: Vec<f32> = x
        .chunks(w)
        .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())
        .collect();
    if frames.is_empty() {
        return 0.0;
    }
    let mut sorted = frames.clone();
    sorted.sort_by(f32::total_cmp);
    let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
    let threshold = (at(0.1) * 4.0).max(at(0.95) * 0.01);
    let (Some(first), Some(last)) = (
        frames.iter().position(|f| *f > threshold),
        frames.iter().rposition(|f| *f > threshold),
    ) else {
        return rms(x);
    };
    rms(&x[first * w..((last + 1) * w).min(x.len())])
}

/// Input gain (dB) that brings a guitar playing at RMS `level` to
/// [`REFERENCE_LEVEL`], the level the factory presets and the tone
/// estimates are made for.
pub fn gain_to_reference_db(level: f32) -> f32 {
    20.0 * (REFERENCE_LEVEL / level.max(1e-6)).log10()
}

/// Shortest recording [`calibrate`] accepts. The benchmark calibrated on
/// three recordings of 10-60 s (median 26 s); a minute is recommended.
pub const MIN_CALIBRATION_SECS: f64 = 15.0;
/// Fewest notes [`calibrate`] accepts: the colour is a mean over notes.
pub const MIN_CALIBRATION_NOTES: usize = 20;

/// Measures the player's guitar from a DI recording of it (mono, at
/// `rate`; the signal before any pedal) and its transcribed `notes`.
pub fn calibrate(di: &[f32], rate: u32, notes: &[NoteEstimate]) -> Result<GuitarCalibration, String> {
    use crate::shared::i18n::tr;
    let di = crate::transcribe::resample::resample(di, rate, RENDER_RATE);
    let seconds = di.len() as f64 / RENDER_RATE as f64;
    if seconds < MIN_CALIBRATION_SECS {
        return Err(crate::trf!(
            "The recording is too short ({seconds:.0} s): play for at least {MIN_CALIBRATION_SECS:.0} s.",
            "A gravação é curta demais ({seconds:.0} s): toque pelo menos {MIN_CALIBRATION_SECS:.0} s."
        ));
    }
    if rms(&di) < 1e-4 {
        return Err(tr("The recording is silent: is the guitar plugged in?", "A gravação está em silêncio: a guitarra está ligada?").into());
    }
    if notes.len() < MIN_CALIBRATION_NOTES {
        return Err(crate::trf!(
            "Only {} notes found: play more notes (at least {MIN_CALIBRATION_NOTES}), single notes and chords.",
            "Só {} notas encontradas: toque mais notas (pelo menos {MIN_CALIBRATION_NOTES}), notas soltas e acordes.",
            notes.len()
        ));
    }
    let stand_in = pluck::render(&stand_in_notes(notes), di.len(), RENDER_RATE);
    Ok(GuitarCalibration {
        colour: colour_from_di(&di, &stand_in),
        seconds: seconds as f32,
        notes: notes.len(),
        level: Some(played_level(&di, RENDER_RATE)),
    })
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Bands a measured [`GuitarColour`] keeps (Hz): below, the difference
/// depends on which notes were played; above, on pick noise and hiss the
/// stand-in lacks. On EGDB the colour of one recording differs from
/// another's by 6-9 dB SD outside this range, 2-4 dB inside
/// (`eval::colour_spread`).
pub const CALIBRATION_HZ: (f32, f32) = (250.0, 8000.0);
/// Largest boost or cut a measured colour keeps.
pub const CALIBRATION_DB: f32 = 9.0;

/// Measures [`GuitarColour`] from a DI recording (48 kHz mono) and the
/// stand-in playing its notes (same length and alignment), limited to
/// [`CALIBRATION_HZ`] (flat outside) and ±[`CALIBRATION_DB`].
pub fn colour_from_di(di: &[f32], stand_in: &[f32]) -> GuitarColour {
    let c = Target::new(di, RENDER_RATE).compare(stand_in);
    let db = c
        .eq_db
        .iter()
        .zip(&c.eq_hz)
        .map(|(v, f)| {
            if (CALIBRATION_HZ.0..=CALIBRATION_HZ.1).contains(f) {
                v.clamp(-CALIBRATION_DB, CALIBRATION_DB)
            } else {
                0.0
            }
        })
        .collect();
    GuitarColour { db, hz: c.eq_hz }
}

/// The mean of colours measured on several recordings of one guitar.
pub fn mean_colour(colours: &[GuitarColour]) -> GuitarColour {
    let Some(first) = colours.first() else {
        return GuitarColour::default();
    };
    let n = colours.len() as f32;
    GuitarColour {
        db: (0..first.db.len()).map(|b| colours.iter().map(|c| c.db[b]).sum::<f32>() / n).collect(),
        hz: first.hz.clone(),
    }
}

/// `x` (48 kHz) filtered with `colour`, as a minimum-phase IR.
pub fn apply_colour(x: &[f32], colour: &GuitarColour) -> Vec<f32> {
    matching::convolve(x, &matching::ir_from_eq(&colour.db, &colour.hz, RENDER_RATE))
}

/// [`estimate`] with the dry signal played from the target's notes
/// (seconds from the start of `target`).
pub fn estimate_from_notes(target: &[f32], notes: &[pluck::Note], opts: &Options) -> Estimate {
    let dry = pluck::render(notes, target.len(), RENDER_RATE);
    fit(target, &dry, opts, DrySource::StandIn)
}
