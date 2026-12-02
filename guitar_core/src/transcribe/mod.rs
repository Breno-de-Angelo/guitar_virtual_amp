//! Automatic tablature from an audio file, fully offline with open-source
//! models:
//!
//! 1. decode the file (Symphonia) and hash it;
//! 2. separate guitar and bass with BS-RoFormer SW or Demucs `htdemucs_6s`,
//!    when installed ([`separation`]); otherwise transcribe from the mix;
//! 3. track beats and downbeats with Beat This! ([`beat_net`]; bars of 2 to
//!    7 beats, the meter may change mid-song), or with the spectral-flux
//!    tracker in 4/4 ([`beats`]) when that model isn't installed;
//! 4. transcribe the guitar with the guitar-trained CRNN ([`guitar_crnn`],
//!    optional) or Basic Pitch, and the bass with Basic Pitch
//!    ([`basic_pitch`]); read bends, vibrato, slides and hammer-ons from
//!    Basic Pitch's pitch contour ([`techniques`]);
//! 5. group chords, quantize each beat to 16ths or 8th triplets, pick
//!    strings/frets (Viterbi over hand positions with a prior learned from
//!    guitarists) and lay out bars ([`arrange`]);
//! 6. save a Guitar Pro 5 file plus sidecar into the tab repository
//!    (`shared::tab::repository`).
//!
//! The optional models come from `scripts/install_transcription_models.sh`.
//! With separation, the stereo guitar stem is also split by pan position
//! ([`stereo`]): guitars on different sides of the mix that play different
//! parts become separate tracks.
//!
//! Everything is blocking; run it on a worker thread. Limits: guitars
//! playing different parts from the same spot of the mix stay one track
//! guitars, no drums/vocals, no palm muting or harmonics.

pub mod arrange;
pub mod basic_pitch;
pub mod beat_net;
pub mod beats;
pub mod drums;
#[cfg(test)]
mod eval;
#[cfg(test)]
mod eval_cached_exports;
#[cfg(test)]
mod eval_saved_tabs;
pub mod fingering_net;
pub mod guitar_crnn;
pub mod others;
pub mod presence;
pub mod resample;
pub mod separation;
pub mod stereo;
pub mod techniques;
pub mod youtube;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::audio_file::decode_file;
use crate::shared::i18n::tr;
use crate::trf;
use crate::shared::tab::model::Score;
use crate::shared::tab::repository::{self, METADATA_VERSION, SourceAudio, TabMetadata, TrackInfo};
use basic_pitch::{NoteEstimate, NoteParams};

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub audio_path: PathBuf,
    pub title: String,
    pub artist: String,
    /// Separate the instruments when a separator is installed.
    pub separate: bool,
    /// Which guitar CRNN to run when both are installed.
    pub guitar_model: guitar_crnn::GuitarModel,
    /// Learned fingering (when installed) or the Viterbi, for guitars.
    pub fingering: fingering_net::Fingering,
    /// Estimate each guitar track's tone and save it as a user preset
    /// tagged with the song (`crate::tone`; needs separation).
    pub tone: bool,
    /// The player's guitar ([`crate::tone::calibrate`]): tone estimates are
    /// fitted for it when set.
    pub guitar_colour: Option<crate::tone::GuitarColour>,
    /// Which instruments may get tracks. The app allows all of them: with
    /// separation, each separated stem becomes tracks only when the song
    /// has that instrument ([`presence`]); without it, guitar and bass are
    /// transcribed from the mix. The CLI can turn some off (`--no-...`)
    /// to save time in benchmarks.
    pub guitar: bool,
    pub bass: bool,
    /// Drum track from the drum stem ([`drums`]; needs separation).
    pub drums: bool,
    /// Tracks of the separator's piano, other and vocals stems ([`others`];
    /// needs separation).
    pub others: bool,
    /// Tab repository folder.
    pub output_dir: PathBuf,
    pub spotify_track_id: Option<String>,
    /// Set by [`run_youtube`]: the video the audio came from.
    pub youtube_video_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Decoding,
    Separating,
    Beats,
    Guitar,
    Techniques,
    Bass,
    Drums,
    Others,
    Saving,
    Tone,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Downloading => tr("Downloading the audio from YouTube", "Baixando o áudio do YouTube"),
            Stage::Decoding => tr("Reading the audio", "Lendo o áudio"),
            Stage::Separating => tr("Separating instruments", "Separando instrumentos"),
            Stage::Beats => tr("Detecting tempo and bars", "Detectando andamento e compassos"),
            Stage::Guitar => tr("Transcribing the guitar", "Transcrevendo a guitarra"),
            Stage::Techniques => tr("Detecting bends, slides and vibratos", "Detectando bends, slides e vibratos"),
            Stage::Bass => tr("Transcribing the bass", "Transcrevendo o baixo"),
            Stage::Drums => tr("Transcribing the drums", "Transcrevendo a bateria"),
            Stage::Others => tr("Transcribing keys, strings and vocals", "Transcrevendo teclados, cordas e voz"),
            Stage::Saving => tr("Saving the tab", "Gravando a tab"),
            Stage::Tone => tr("Estimating the guitar tone", "Estimando o timbre da guitarra"),
        }
    }

    /// Share of the whole job before this stage, and this stage's share.
    fn span(self, separating: bool) -> (f32, f32) {
        let sep = if separating { 0.35 } else { 0.0 };
        match self {
            Stage::Downloading | Stage::Decoding => (0.0, 0.05),
            Stage::Separating => (0.05, sep),
            Stage::Beats => (0.05 + sep, 0.05),
            Stage::Guitar => (0.10 + sep, (0.83 - sep) * 0.45),
            Stage::Techniques => (0.10 + sep + (0.83 - sep) * 0.45, (0.83 - sep) * 0.15),
            Stage::Bass => (0.10 + sep + (0.83 - sep) * 0.6, (0.83 - sep) * 0.2),
            Stage::Drums => (0.10 + sep + (0.83 - sep) * 0.8, (0.83 - sep) * 0.05),
            Stage::Others => (0.10 + sep + (0.83 - sep) * 0.85, (0.83 - sep) * 0.15),
            Stage::Saving => (0.93, 0.02),
            Stage::Tone => (0.95, 0.05),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// Whole job, 0..=1.
    pub overall: f32,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub tab_path: PathBuf,
    pub metadata: TabMetadata,
    pub score: Score,
    /// True when the same audio had been transcribed before and was redone.
    pub replaced: bool,
    /// Notes of the first guitar track as transcribed, before quantization
    /// (audio time).
    pub guitar_notes: Vec<NoteEstimate>,
    /// Techniques of `guitar_notes`, index for index.
    pub guitar_techniques: Vec<techniques::Technique>,
    /// With [`Request::tone`]: (track name, preset file), two per guitar
    /// track (`tone::save_presets`).
    pub tone_presets: Vec<(String, PathBuf)>,
}

/// Splits "Artist - Title" file names; otherwise the whole stem is the title.
pub fn guess_artist_title(path: &Path) -> (String, String) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = stem.replace('_', " ");
    // Drop a leading track number ("01 - ", "01. ").
    let trimmed = stem
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['.', ' ', '-']);
    let stem = if trimmed.len() + 2 < stem.len() && !trimmed.is_empty() {
        trimmed.to_string()
    } else {
        stem
    };
    match stem.split_once(" - ") {
        Some((artist, title)) => (artist.trim().to_string(), title.trim().to_string()),
        None => (String::new(), stem.trim().to_string()),
    }
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("cancelado".into())
    } else {
        Ok(())
    }
}

/// Decoded mono audio, resampled on demand for each model.
#[derive(Clone)]
struct Mono {
    samples: Vec<f32>,
    rate: u32,
}

impl Mono {
    fn load(path: &Path) -> Result<Self, String> {
        let audio = decode_file(path)?;
        Ok(Self {
            samples: audio.samples,
            rate: audio.sample_rate,
        })
    }

    fn duration(&self) -> f64 {
        self.samples.len() as f64 / self.rate.max(1) as f64
    }

    fn at(&self, rate: u32) -> Vec<f32> {
        resample::resample(&self.samples, self.rate, rate)
    }
}

/// Runs `job(0..count)` on up to `max_threads` worker threads (model
/// inference on independent audio windows), reporting the finished share to
/// `progress` from the calling thread. Stops at the first error or when
/// `cancel` is set.
pub(crate) fn parallel_map<T: Send>(
    count: usize,
    max_threads: usize,
    job: &(dyn Fn(usize) -> Result<T, String> + Sync),
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Vec<T>, String> {
    use std::sync::atomic::AtomicUsize;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, max_threads.max(1))
        .min(count.max(1));
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Result<T, String>)>();
    let mut results: Vec<Option<T>> = (0..count).map(|_| None).collect();
    let mut error = None;
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (next, failed, tx) = (&next, &failed, tx.clone());
            scope.spawn(move || {
                while !cancel.load(Ordering::Relaxed) && !failed.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let result = job(i);
                    if result.is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    if tx.send((i, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut done = 0;
        for (i, result) in rx {
            match result {
                Ok(value) => {
                    results[i] = Some(value);
                    done += 1;
                    progress(done as f32 / count.max(1) as f32);
                }
                Err(e) => error = Some(e),
            }
        }
    });
    if let Some(e) = error {
        return Err(e);
    }
    check(cancel)?;
    results
        .into_iter()
        .map(|r| r.ok_or_else(|| tr("window without a result", "janela sem resultado").to_string()))
        .collect()
}

/// Which optional models are installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledModels {
    /// The GAPS guitar CRNN (`scripts/install_transcription_models.sh`), or
    /// the `GVA_GUITAR_MODEL` file.
    pub guitar_crnn: bool,
    /// The local electric fine-tune ([`guitar_crnn::ELECTRIC_MODEL_FILE`]).
    pub electric_crnn: bool,
    /// Engine name of the Beat This! checkpoint that will run.
    pub beat_tracker: Option<&'static str>,
    /// The local learned fingering model ([`fingering_net::MODEL_FILE`]).
    pub fingering_tagger: bool,
}

impl InstalledModels {
    /// Everything `scripts/install_transcription_models.sh` installs.
    pub fn complete(&self) -> bool {
        self.guitar_crnn && self.beat_tracker == Some(beat_net::FINAL_ENGINE_NAME)
    }
}

pub fn installed_models() -> InstalledModels {
    InstalledModels {
        guitar_crnn: guitar_crnn::find_model().is_some(),
        electric_crnn: guitar_crnn::find_electric_model().is_some(),
        beat_tracker: beat_net::find_models().map(|m| m.name),
        fingering_tagger: fingering_net::find_model().is_some(),
    }
}

/// Engine name of the guitar notes model for `choice`, as recorded in
/// the tab's metadata.
pub fn guitar_engine_name(choice: guitar_crnn::GuitarModel) -> &'static str {
    guitar_engine(choice, false).name()
}

/// Note transcription model for a stem.
#[derive(Clone, Debug, PartialEq)]
enum Engine {
    BasicPitch(NoteParams),
    /// Guitar CRNN at this ONNX path, with its engine name.
    GuitarCrnn(PathBuf, guitar_crnn::Decoder, &'static str),
}

impl Engine {
    /// `prune_weak` ratios: Basic Pitch reports a string's harmonics as
    /// notes; the guitar CRNN was trained not to, so it only loses
    /// detections much weaker than what starts with them.
    fn pruning(&self) -> (f32, f32) {
        match self {
            Engine::BasicPitch(_) => (0.25, 1.0),
            Engine::GuitarCrnn(..) => (0.1, 0.0),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Engine::BasicPitch(_) => "basic-pitch icassp_2022 (tract)",
            Engine::GuitarCrnn(_, _, name) => name,
        }
    }
}

/// The guitar CRNN `choice` when installed (GAPS when the electric one
/// isn't; unless `GVA_GUITAR_ENGINE=basic-pitch`), else Basic Pitch.
/// Relaxed extraction is calibrated for outputs of the lead/rhythm model.
fn guitar_engine(choice: guitar_crnn::GuitarModel, split_stem: bool) -> Engine {
    let forced_basic = std::env::var("GVA_GUITAR_ENGINE").is_ok_and(|v| v == "basic-pitch");
    match guitar_crnn::find_model_for(choice) {
        Some((path, name)) if !forced_basic => {
            Engine::GuitarCrnn(path, guitar_crnn::Decoder::for_guitar(name, split_stem), name)
        }
        _ => Engine::BasicPitch(NoteParams::guitar()),
    }
}

/// Drops detections that are probably overtones or bleed: notes much weaker
/// than the loudest note starting with them, and notes an octave, an octave
/// and a fifth or two octaves above a louder note starting with them (the
/// model often reports a string's 2nd-4th harmonics as notes).
fn prune_weak(notes: Vec<NoteEstimate>, ratio: f32, overtone_ratio: f32) -> Vec<NoteEstimate> {
    let mut kept = Vec::with_capacity(notes.len());
    for note in &notes {
        let together = notes.iter().filter(|o| (o.start - note.start).abs() < 0.04);
        let loudest = together.clone().map(|o| o.amplitude).fold(0.0f32, f32::max);
        let overtone = together
            .filter(|o| matches!(note.pitch.checked_sub(o.pitch), Some(12 | 19 | 24)))
            .any(|o| note.amplitude < o.amplitude * overtone_ratio);
        if note.amplitude >= loudest * ratio && !overtone {
            kept.push(*note);
        }
    }
    kept
}

/// Notes of a stem, plus Basic Pitch's posteriors when that was the engine
/// (their contour serves technique detection).
fn transcribe_stem(
    audio: &Mono,
    engine: &Engine,
    stage: Stage,
    separating: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(Vec<NoteEstimate>, Option<basic_pitch::Posteriors>), String> {
    #[cfg(test)]
    let cached = eval::cached_notes(audio, engine);
    #[cfg(not(test))]
    let cached = None;
    let (notes, post) = match cached {
        Some(notes) => (notes, None),
        None => {
            let (notes, post) =
                transcribe_stem_uncached(audio, engine, stage, separating, progress, cancel)?;
            #[cfg(test)]
            eval::cache_notes(audio, engine, &notes);
            (notes, post)
        }
    };
    let (ratio, overtone_ratio) = engine.pruning();
    Ok((prune_weak(notes, ratio, overtone_ratio), post))
}

fn transcribe_stem_uncached(
    audio: &Mono,
    engine: &Engine,
    stage: Stage,
    separating: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(Vec<NoteEstimate>, Option<basic_pitch::Posteriors>), String> {
    let (base, share) = stage.span(separating);
    let mut report = |p: f32| {
        progress(Progress {
            stage,
            overall: base + share * p,
        })
    };
    match engine {
        Engine::BasicPitch(params) => {
            let post =
                basic_pitch::posteriors(&audio.at(basic_pitch::SAMPLE_RATE), &mut report, cancel)?;
            let notes = basic_pitch::extract_notes(&post, params);
            Ok((notes, Some(post)))
        }
        Engine::GuitarCrnn(path, decoder, _) => {
            let samples = audio.at(guitar_crnn::SAMPLE_RATE);
            let post = guitar_crnn::posteriors(path, &samples, &mut report, cancel)?;
            let notes = decoder.extract(&post);
            Ok((decoder.finish_repeats(notes, &post, &samples), None))
        }
    }
}

/// Notes of a mono guitar recording (`samples` at `rate`), such as the
/// player's DI for [`crate::tone::calibrate`], with the guitar model
/// `choice` (Basic Pitch when it isn't installed). `progress` gets 0..1.
pub fn guitar_notes(
    samples: &[f32],
    rate: u32,
    choice: guitar_crnn::GuitarModel,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Vec<NoteEstimate>, String> {
    let audio = Mono {
        samples: samples.to_vec(),
        rate,
    };
    let (base, share) = Stage::Guitar.span(false);
    let mut report = |p: Progress| progress(((p.overall - base) / share).clamp(0.0, 1.0));
    let (notes, _) = transcribe_stem(&audio, &guitar_engine(choice, false), Stage::Guitar, false, &mut report, cancel)?;
    Ok(notes)
}

/// Measures the player's guitar from a DI recording of it: its notes
/// ([`guitar_notes`]), then [`crate::tone::calibrate`]. Blocking: worker
/// threads only.
pub fn calibrate_guitar(
    samples: &[f32],
    rate: u32,
    choice: guitar_crnn::GuitarModel,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<crate::tone::GuitarCalibration, String> {
    let notes = guitar_notes(samples, rate, choice, progress, cancel)?;
    crate::tone::calibrate(samples, rate, &notes)
}

/// A pan part needs this share of the guitar stem's energy to be
/// transcribed on its own.
const MIN_PART_SHARE: f32 = 0.12;
/// Parts whose transcriptions agree this much (note F1) are one guitar
/// (double-tracked, or one guitar panned between two parts).
const SAME_PART_F1: f64 = 0.5;

/// Longest echo between two pan parts that still counts as one guitar (a
/// stereo or ping-pong delay puts late copies of its notes on one side).
const MAX_ECHO_SECS: f64 = 0.8;

/// Note F1 between two transcriptions (same pitch, onsets within 50 ms),
/// with `b` shifted by `lag` seconds.
fn agreement_at(a: &[NoteEstimate], b: &[NoteEstimate], lag: f64) -> f64 {
    // `b` sorted by start: binary search the 50 ms window of each note.
    let mut used = vec![false; b.len()];
    let mut hits = 0usize;
    for n in a {
        let t = n.start + lag;
        let from = b.partition_point(|m| m.start < t - 0.05);
        if let Some(j) = (from..b.len())
            .take_while(|&j| b[j].start <= t + 0.05)
            .find(|&j| !used[j] && b[j].pitch == n.pitch)
        {
            used[j] = true;
            hits += 1;
        }
    }
    2.0 * hits as f64 / (a.len() + b.len()).max(1) as f64
}

/// How much two transcriptions are the same playing: the best note F1
/// over echoes of `b` up to [`MAX_ECHO_SECS`] late.
fn agreement(a: &[NoteEstimate], b: &[NoteEstimate]) -> f64 {
    let mut b = b.to_vec();
    b.sort_by(|x, y| x.start.total_cmp(&y.start));
    (0..=(MAX_ECHO_SECS * 100.0) as usize)
        .map(|k| agreement_at(a, &b, k as f64 * 0.01))
        .fold(0.0, f64::max)
}

/// Share of a part's note onsets that are chords (2+ notes together).
fn chord_share(notes: &[NoteEstimate]) -> f64 {
    let chorded = notes
        .iter()
        .filter(|n| {
            notes
                .iter()
                .any(|o| !std::ptr::eq(*n, o) && (o.start - n.start).abs() < 0.035)
        })
        .count();
    chorded as f64 / notes.len().max(1) as f64
}

/// A transcribed guitar part.
struct GuitarPart {
    /// The part's audio (its pan region of the stem, or the whole input).
    audio: Mono,
    notes: Vec<NoteEstimate>,
    techniques: Vec<techniques::Technique>,
    side: Option<stereo::Side>,
    share: f32,
    /// The lead guitar, from the lead/rhythm model's lead stem.
    lead: bool,
}

/// The guitar stem split by the lead/rhythm model
/// ([`separation::split_lead`]): its lead stem, and the rest.
pub(crate) struct LeadSplit {
    pub lead: crate::backend::audio_file::DecodedStereo,
    pub rhythm: crate::backend::audio_file::DecodedStereo,
}

impl LeadSplit {
    /// `rhythm` = `guitar` - `lead`, sample by sample (both stereo at the
    /// same rate; the model keeps the length up to a few samples).
    pub fn new(
        guitar: &crate::backend::audio_file::DecodedStereo,
        lead: crate::backend::audio_file::DecodedStereo,
    ) -> Option<Self> {
        if lead.sample_rate != guitar.sample_rate {
            return None;
        }
        let n = guitar.left.len().min(lead.left.len());
        let sub = |a: &[f32], b: &[f32]| -> Vec<f32> { (0..n).map(|i| a[i] - b[i]).collect() };
        let rhythm = crate::backend::audio_file::DecodedStereo {
            left: sub(&guitar.left, &lead.left),
            right: sub(&guitar.right, &lead.right),
            sample_rate: guitar.sample_rate,
            mono_source: guitar.mono_source,
        };
        Some(Self { lead, rhythm })
    }
}

/// A piano, strings/synth or vocal part to transcribe: a separator stem,
/// or one half of the vocals split into lead and backing.
struct OtherPart {
    stem: others::OtherStem,
    audio: Mono,
    /// `TrackInfo::stem`: "vocals", "vocals (lead)", "vocals (backing)"...
    label: String,
    /// Track name when the part isn't the stem's only track.
    name: Option<String>,
}

/// The backing vocals need this share of the vocal stem's power to be a
/// track of their own. The lead vocal the model misses lands in the
/// backing half, so a song without backing vocals still has some there
/// (Sultans of Swing: 0.047). On 218 MoisesDB windows with vocals (backing
/// vocals = 10% of the isolated vocal tracks' power), 0.06 got 83% / 82%
/// of the songs right on the held-out halves, against 77% at 0.03 and 59%
/// for never splitting.
const MIN_BACKING_SHARE: f64 = 0.06;

/// The vocal stem at `vocals` split by the lead/backing model: `(lead,
/// backing)` mid signals, or `None` when the backing vocals are too quiet
/// to be a part ([`MIN_BACKING_SHARE`]).
fn split_vocals(
    model: &separation::LeadRhythm,
    vocals: &Path,
    work_dir: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Option<(Mono, Mono)>, String> {
    let stereo = crate::backend::audio_file::decode_file_stereo(vocals)?;
    let lead = separation::split_lead(model, vocals, work_dir, progress, cancel)
        .and_then(|path| crate::backend::audio_file::decode_file_stereo(&path))?;
    // The model's target is the lead vocal; the rest of the stem the backing.
    let split = LeadSplit::new(&stereo, lead).ok_or("lead/backing vocals: sample rates differ")?;
    Ok(keep_backing(mid(&split.lead), mid(&split.rhythm)))
}

fn keep_backing(lead: Mono, backing: Mono) -> Option<(Mono, Mono)> {
    let power = |x: &[f32]| x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
    let share = power(&backing.samples) / (power(&lead.samples) + power(&backing.samples)).max(1e-12);
    (share >= MIN_BACKING_SHARE).then_some((lead, backing))
}

/// Is the separator stem `name` an instrument of the song ([`presence`])?
fn stem_present(name: &str, stem: &Mono, mix: &Mono) -> bool {
    if stem.rate == mix.rate {
        presence::is_present(name, &stem.samples, &mix.samples, mix.rate)
    } else {
        presence::is_present(name, &stem.at(mix.rate), &mix.samples, mix.rate)
    }
}

/// Mid signal `(left + right) / 2` of a stereo stem.
fn mid(st: &crate::backend::audio_file::DecodedStereo) -> Mono {
    Mono {
        samples: st.left.iter().zip(&st.right).map(|(l, r)| 0.5 * (l + r)).collect(),
        rate: st.sample_rate,
    }
}

/// The lead stem needs this share of the guitar stem's power to be a
/// track (a song without a solo still leaks a little into it).
const MIN_LEAD_SHARE: f64 = 0.03;
/// ...and this many notes where it plays.
const MIN_LEAD_NOTES: usize = 20;
/// Lead notes count only where the lead stem is within this many dB of the
/// rhythm stem (window [`LEAD_WINDOW_SECS`]): elsewhere it holds bleed.
const LEAD_GATE_DB: f64 = 12.0;
const LEAD_WINDOW_SECS: f64 = 0.5;

/// Per window of [`LEAD_WINDOW_SECS`]: does the lead play there?
fn lead_activity(split: &LeadSplit) -> Vec<bool> {
    let w = ((LEAD_WINDOW_SECS * split.lead.sample_rate as f64) as usize).max(1);
    let n = split.lead.left.len().min(split.rhythm.left.len());
    let power = |st: &crate::backend::audio_file::DecodedStereo, a: usize, b: usize| {
        (a..b)
            .map(|i| (st.left[i] as f64).powi(2) + (st.right[i] as f64).powi(2))
            .sum::<f64>()
    };
    let floor = 10f64.powf(-LEAD_GATE_DB / 10.0);
    (0..n.div_ceil(w))
        .map(|k| {
            let (a, b) = (k * w, ((k + 1) * w).min(n));
            let lead = power(&split.lead, a, b);
            lead > 1e-9 * (b - a) as f64 && lead >= floor * power(&split.rhythm, a, b)
        })
        .collect()
}

/// Keeps the notes (and their techniques) that start while the lead plays.
fn gate_lead_notes(
    notes: Vec<NoteEstimate>,
    techniques: Vec<techniques::Technique>,
    active: &[bool],
) -> (Vec<NoteEstimate>, Vec<techniques::Technique>) {
    notes
        .into_iter()
        .zip(techniques)
        .filter(|(n, _)| {
            let k = (n.start / LEAD_WINDOW_SECS).max(0.0) as usize;
            active.get(k).copied().unwrap_or(false)
        })
        .unzip()
}

/// Pan split on, unless `GVA_SPLIT_GUITARS=0`.
fn split_enabled() -> bool {
    std::env::var("GVA_SPLIT_GUITARS").map_or(true, |v| v != "0")
}

/// Progress of part `k` of `count` inside `stage`'s span.
fn part_progress<'a>(
    progress: &'a mut dyn FnMut(Progress),
    separating: bool,
    k: usize,
    count: usize,
) -> impl FnMut(Progress) + 'a {
    move |p: Progress| {
        let (base, share) = p.stage.span(separating);
        let f = if share > 0.0 {
            ((p.overall - base) / share).clamp(0.0, 1.0)
        } else {
            0.0
        };
        progress(Progress {
            stage: p.stage,
            overall: base + share * (k as f32 + f) / count.max(1) as f32,
        })
    }
}

/// Notes and techniques of the guitar: one part from `audio`, or, given
/// the stereo stem, one per pan region with its own share of the stem
/// (left, center, right). Regions whose notes agree are one guitar and
/// keep only the loudest; regions with few notes are bleed. Returns the
/// parts with the most chorded first (the rhythm guitar).
///
/// With `lead` (the lead/rhythm model's split), the rhythm stem is one
/// part and the lead stem a second one, when it holds a part
/// ([`MIN_LEAD_SHARE`], [`MIN_LEAD_NOTES`], notes only where it plays)
/// that isn't what the rhythm part plays. When it doesn't, the whole
/// guitar stem is the one part (with `whole_engine`, the engine for
/// unsplit stems): the rhythm stem lacks what the model moved to the lead
/// stem, often the same guitarist's fills, and those notes would be in no
/// track. The rhythm stem isn't split by
/// pan: on MoisesDB's songs with 2+ guitars (`eval_guitar_split`) that
/// added a wrong extra track to a third of the songs for no gain in
/// per-guitar F1 (held-out half, Python mirror: rhythm + lead 0.417, with
/// the rhythm pan split 0.426, pan split alone 0.337; right number of
/// tracks 69% / 48% / 35%). On all 222 MoisesDB windows (108 with one
/// guitar), splitting the rhythm stem by pan gave the right number of
/// guitar tracks in 33% of the songs against 57% without it, and no
/// per-song feature tried (pan shares, note agreement, onset or spectral
/// correlation between the parts) told when the split would help.
#[allow(clippy::too_many_arguments)]
fn transcribe_guitars(
    audio: &Mono,
    stereo_stem: Option<&crate::backend::audio_file::DecodedStereo>,
    lead: Option<&LeadSplit>,
    engine: &Engine,
    whole_engine: &Engine,
    separating: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Vec<GuitarPart>, String> {
    let Some(split) = lead else {
        return transcribe_pan_parts(audio, stereo_stem, engine, separating, progress, cancel);
    };
    let whole = |progress: &mut dyn FnMut(Progress)| {
        let mut sub = part_progress(progress, separating, 1, 2);
        transcribe_pan_parts(audio, None, whole_engine, separating, &mut sub, cancel)
    };
    // The lead stem first: is it a part of its own?
    let lead_audio = mid(&split.lead);
    let power = |x: &[f32]| x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64;
    let share = power(&lead_audio.samples) / power(&audio.samples).max(1e-12);
    if share < MIN_LEAD_SHARE {
        return whole(progress);
    }
    let (notes, techniques) = {
        let mut sub = part_progress(progress, separating, 0, 2);
        let (notes, post) =
            transcribe_stem(&lead_audio, engine, Stage::Guitar, separating, &mut sub, cancel)?;
        let (notes, techniques) =
            detect_techniques(&lead_audio, notes, post, separating, &mut sub, cancel)?;
        gate_lead_notes(notes, techniques, &lead_activity(split))
    };
    if notes.len() < MIN_LEAD_NOTES {
        return whole(progress);
    }
    let rhythm = mid(&split.rhythm);
    let mut parts = {
        let mut sub = part_progress(progress, separating, 1, 2);
        let mut rhythm_engine = engine.clone();
        if let Engine::GuitarCrnn(_, decoder, name) = &mut rhythm_engine {
            *decoder = decoder.on_rhythm_stem(name);
        }
        transcribe_pan_parts(&rhythm, None, &rhythm_engine, separating, &mut sub, cancel)?
    };
    let same = parts.iter().any(|k| {
        agreement(&k.notes, &notes) >= SAME_PART_F1 || agreement(&notes, &k.notes) >= SAME_PART_F1
    });
    if same {
        // The lead stem plays what the rhythm stem plays: one guitar.
        return whole(progress);
    }
    parts.push(GuitarPart {
        audio: lead_audio,
        notes,
        techniques,
        side: None,
        share: share as f32,
        lead: true,
    });
    Ok(parts)
}

/// [`transcribe_guitars`] without a lead stem: the pan parts of
/// `stereo_stem`, or `audio` as one part.
fn transcribe_pan_parts(
    audio: &Mono,
    stereo_stem: Option<&crate::backend::audio_file::DecodedStereo>,
    engine: &Engine,
    separating: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Vec<GuitarPart>, String> {
    let candidates: Vec<(Mono, Option<stereo::Side>, f32)> = match stereo_stem {
        Some(st) if !st.mono_source && split_enabled() => {
            let parts: Vec<_> = stereo::split_by_pan(&st.left, &st.right)
                .into_iter()
                .filter(|p| p.share >= MIN_PART_SHARE)
                .collect();
            if parts.len() >= 2 {
                parts
                    .into_iter()
                    .map(|p| {
                        let mono = Mono {
                            samples: p.samples,
                            rate: st.sample_rate,
                        };
                        (mono, Some(p.side), p.share)
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };
    if candidates.is_empty() {
        let (notes, post) =
            transcribe_stem(audio, engine, Stage::Guitar, separating, progress, cancel)?;
        let (notes, techniques) =
            detect_techniques(audio, notes, post, separating, progress, cancel)?;
        return Ok(vec![GuitarPart {
            audio: Mono {
                samples: audio.samples.clone(),
                rate: audio.rate,
            },
            notes,
            techniques,
            side: None,
            share: 1.0,
            lead: false,
        }]);
    }
    let count = candidates.len();
    let mut parts: Vec<GuitarPart> = Vec::with_capacity(count);
    for (k, (part_audio, side, share)) in candidates.into_iter().enumerate() {
        let mut sub = part_progress(progress, separating, k, count);
        let (notes, post) = transcribe_stem(
            &part_audio,
            engine,
            Stage::Guitar,
            separating,
            &mut sub,
            cancel,
        )?;
        let (notes, techniques) =
            detect_techniques(&part_audio, notes, post, separating, &mut sub, cancel)?;
        parts.push(GuitarPart {
            audio: part_audio,
            notes,
            techniques,
            side,
            share,
            lead: false,
        });
    }
    // Loudest first; a part that plays what a louder one plays is the same
    // guitar.
    parts.sort_by(|a, b| b.share.total_cmp(&a.share));
    let most = parts.iter().map(|p| p.notes.len()).max().unwrap_or(0);
    let mut kept: Vec<GuitarPart> = Vec::new();
    for part in parts {
        let same = kept.iter().any(|k| {
            agreement(&k.notes, &part.notes) >= SAME_PART_F1
                || agreement(&part.notes, &k.notes) >= SAME_PART_F1
        });
        let bleed = part.notes.len() * 10 < most;
        if !same && !bleed {
            kept.push(part);
        }
    }
    kept.sort_by(|a, b| chord_share(&b.notes).total_cmp(&chord_share(&a.notes)));
    Ok(kept)
}

/// Technique detection on, unless `GVA_TECHNIQUES=0`.
fn techniques_enabled() -> bool {
    std::env::var("GVA_TECHNIQUES").map_or(true, |v| v != "0")
}

/// Bends, vibrato, slides and hammer-ons of the guitar notes, from Basic
/// Pitch's contour (`post`, computed here when the guitar engine wasn't
/// Basic Pitch). Bent notes the model split in two come back merged.
fn detect_techniques(
    audio: &Mono,
    notes: Vec<NoteEstimate>,
    post: Option<basic_pitch::Posteriors>,
    separating: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(Vec<NoteEstimate>, Vec<techniques::Technique>), String> {
    let (base, share) = Stage::Techniques.span(separating);
    progress(Progress {
        stage: Stage::Techniques,
        overall: base,
    });
    if notes.is_empty() || !techniques_enabled() {
        let n = notes.len();
        return Ok((notes, vec![techniques::Technique::default(); n]));
    }
    let samples = audio.at(basic_pitch::SAMPLE_RATE);
    let post = match post {
        Some(post) => post,
        None => basic_pitch::posteriors(
            &samples,
            &mut |p| {
                progress(Progress {
                    stage: Stage::Techniques,
                    overall: base + share * p,
                })
            },
            cancel,
        )?,
    };
    check(cancel)?;
    let evidence = techniques::Evidence {
        post: &post,
        audio: &samples,
        rate: basic_pitch::SAMPLE_RATE,
    };
    Ok(techniques::detect(
        notes,
        &evidence,
        &techniques::TechniqueParams::default(),
    ))
}

/// Beats, meter and tempo of the song.
#[derive(Clone, Debug, PartialEq)]
struct Rhythm {
    /// Beat times in seconds.
    beats: Vec<f64>,
    /// Indices into `beats` of the downbeats.
    downbeats: Vec<usize>,
    bpm: f64,
    engine: &'static str,
}

/// Beats from Beat This! on the mix when installed (it handles any
/// instrumentation and meter); otherwise the DSP tracker, on the drum stem
/// when there is one (kick and snare mark the beats far better than
/// strummed chords) or the mix, in 4/4.
fn track_rhythm(mix: &Mono, drums: Option<&Mono>, cancel: &AtomicBool) -> Result<Rhythm, String> {
    if let Some(models) = beat_net::find_models() {
        let audio = mix.at(beat_net::SAMPLE_RATE);
        let track = beat_net::track(&models.front, &models.net, &audio, cancel)?;
        if track.beats.len() >= 8 {
            return Ok(Rhythm {
                bpm: track.bpm().unwrap_or(120.0),
                beats: track.beats,
                downbeats: track.downbeats,
                engine: models.name,
            });
        }
    }
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
    let source = match drums {
        Some(d) if rms(&d.samples) > 0.1 * rms(&mix.samples) => d,
        _ => mix,
    };
    let env = beats::onset_envelope(&source.at(beats::SAMPLE_RATE), beats::SAMPLE_RATE);
    let bpm = beats::estimate_tempo(&env);
    let frames = beats::track_beats(&env, bpm);
    let phase = beats::downbeat_phase(&env, &frames);
    Ok(Rhythm {
        beats: beats::frame_times(&env, &frames),
        downbeats: beats::regular_downbeats(frames.len(), phase),
        bpm,
        engine: "spectral flux + DP",
    })
}

/// Share of the whole job taken by the YouTube download.
const DOWNLOAD_SHARE: f32 = 0.15;

/// Downloads the audio of YouTube video `video_id` (into the app's audio
/// cache, reused next time) and transcribes it. `request.audio_path` is
/// replaced by the downloaded file.
pub fn run_youtube(
    ytdlp: &Path,
    video_id: &str,
    mut request: Request,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Output, String> {
    let dir = youtube::audio_cache_dir()
        .ok_or(tr("no data folder to keep the audio in", "sem pasta de dados para guardar o áudio"))?;
    progress(Progress {
        stage: Stage::Downloading,
        overall: 0.0,
    });
    request.audio_path = youtube::download_audio(
        ytdlp,
        video_id,
        &dir,
        &mut |p| {
            progress(Progress {
                stage: Stage::Downloading,
                overall: DOWNLOAD_SHARE * p,
            })
        },
        cancel,
    )?;
    request.youtube_video_id = Some(video_id.to_string());
    run(
        &request,
        &mut |p| {
            progress(Progress {
                stage: p.stage,
                overall: DOWNLOAD_SHARE + (1.0 - DOWNLOAD_SHARE) * p.overall,
            })
        },
        cancel,
    )
}

/// Separates the recording of an already transcribed tab again and saves
/// each track's isolated audio with it ([`repository::write_track_audio`]),
/// from the stem the track was transcribed from (`TrackInfo::stem`).
/// Returns the updated metadata (also saved).
pub fn separate_tab_tracks(
    tab_path: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<TabMetadata, String> {
    let mut meta = repository::load_metadata(tab_path)
        .ok_or_else(|| tr("this tab has no transcription data", "esta tab não tem dados de transcrição").to_string())?;
    let source = meta.source.path.clone().filter(|p| p.is_file()).ok_or_else(|| {
        trf!("the recording isn't there anymore ({})", "a gravação não está mais lá ({})", meta.source.file_name)
    })?;
    let separator = separation::vocal_isolation::separator_for_rebuild(&meta)
        .ok_or_else(|| tr("the source separator for this tab is not installed", "o separador de instrumentos desta tab não está instalado").to_string())?;
    let wants = |prefix: &str| meta.tracks.iter().any(|t| t.stem.starts_with(prefix));
    let (wants_lead, wants_pan) = (wants("guitar (base") || wants("guitar (solo)"), wants("guitar ("));
    let lead_model = wants_lead.then(separation::find_lead_rhythm).flatten();
    let vocal_model = wants("vocals (").then(|| separation::karaoke::for_rebuild(&separator, &meta.separation)).transpose()?;
    let wants_rhythm_pan = wants("guitar (base ");
    let second = lead_model.is_some() as usize + vocal_model.is_some() as usize;
    let sep_share = 0.9 - 0.15 * second as f32;
    let work_dir = std::env::temp_dir().join(format!("gva_tracks_{}_{}", std::process::id(), meta.source.sha256.get(..12).unwrap_or("tab")));
    let result = (|| {
        let stems = separation::vocal_isolation::separate_for_tracks(
            &separator, &source, &work_dir, separation::vocal_isolation::requested_by(&meta),
            &mut |p| progress(sep_share * p), cancel,
        )?;
        stems.check_vocal_rebuild(&meta, &separator)?;
        let guitar = crate::backend::audio_file::decode_file_stereo(&stems.path("guitar")).ok();
        let split = match (&lead_model, &guitar) {
            (Some(model), Some(st)) if !st.mono_source => {
                let lead = separation::split_lead(
                    model,
                    &stems.path("guitar"),
                    &work_dir,
                    &mut |p| progress(sep_share + 0.15 * p),
                    cancel,
                )
                .and_then(|path| crate::backend::audio_file::decode_file_stereo(&path));
                lead.ok().and_then(|lead| LeadSplit::new(st, lead))
            }
            _ => None,
        };
        check(cancel)?;
        let vocals = match &vocal_model {
            Some(model) => {
                let start = 0.9 - 0.15 * vocal_model.is_some() as usize as f32;
                let (lead, backing, _) = model.split(&stems, &work_dir, &mut |p| progress(start + 0.15 * p), cancel)?
                    .ok_or_else(|| tr("recorded vocal split did not pass the backing gate", "a divisão vocal gravada não atingiu o limiar de apoio"))?;
                Some((lead, backing))
            }
            None => None,
        };
        check(cancel)?;
        let pans = match &guitar {
            Some(st) if wants_pan && !st.mono_source => stereo::split_by_pan(&st.left, &st.right),
            _ => Vec::new(),
        };
        // The rhythm guitar split by pan ("guitar (base <side>)").
        let rhythm_pans = match &split {
            Some(s) if wants_rhythm_pan => stereo::split_by_pan(&s.rhythm.left, &s.rhythm.right),
            _ => Vec::new(),
        };
        let rate = guitar.as_ref().map_or(44_100, |g| g.sample_rate);
        let pan_part = |parts: &[stereo::PanPart], side: &str| {
            parts
                .iter()
                .find(|p| p.side.label() == side)
                .map(|p| Mono { samples: p.samples.clone(), rate })
        };
        let audio: Vec<Option<Mono>> = meta
            .tracks
            .iter()
            .map(|t| match t.stem.as_str() {
                "guitar" => guitar.as_ref().map(mid),
                "guitar (base)" => split.as_ref().map(|s| mid(&s.rhythm)),
                "guitar (solo)" => split.as_ref().map(|s| mid(&s.lead)),
                "vocals (lead)" => vocals.as_ref().map(|(lead, _)| lead.clone()),
                "vocals (backing)" => vocals.as_ref().map(|(_, backing)| backing.clone()),
                "mix" => None,
                stem if stem.starts_with("guitar (base ") => {
                    pan_part(&rhythm_pans, stem.trim_start_matches("guitar (base ").trim_end_matches(')'))
                }
                stem if stem.starts_with("guitar (") => {
                    pan_part(&pans, stem.trim_start_matches("guitar (").trim_end_matches(')'))
                }
                stem => Mono::load(&stems.path(stem)).ok(),
            })
            .collect();
        progress(0.9);
        let audio: Vec<Option<repository::TrackAudio>> = audio
            .iter()
            .map(|a| a.as_ref().map(|m| repository::TrackAudio { samples: &m.samples, sample_rate: m.rate }))
            .collect();
        // Rebuilding audio does not change which models transcribed the notes.
        repository::write_track_audio(tab_path, &mut meta, &audio);
        repository::save_metadata(tab_path, &meta)?;
        progress(1.0);
        Ok(meta.clone())
    })();
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

/// Runs the whole pipeline and saves the result into `request.output_dir`.
pub fn run(
    request: &Request,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Output, String> {
    if !request.guitar && !request.bass && !((request.others || request.drums) && request.separate) {
        return Err(tr("choose at least one instrument", "escolha pelo menos um instrumento").into());
    }
    let separator = request.separate.then(separation::find_separator).flatten();
    let separating = separator.is_some();
    let report = |progress: &mut dyn FnMut(Progress), stage: Stage, fraction: f32| {
        let (base, share) = stage.span(separating);
        progress(Progress {
            stage,
            overall: base + share * fraction,
        });
    };

    report(progress, Stage::Decoding, 0.0);
    let sha256 = repository::file_sha256(&request.audio_path)
        .map_err(|e| trf!("couldn't read the audio: {e}", "não foi possível ler o áudio: {e}"))?;
    let replaced = repository::find_by_audio_hash(&request.output_dir, &sha256).is_some();
    let mix = Mono::load(&request.audio_path)?;
    let duration = mix.duration();
    check(cancel)?;

    // Stems (or the mix, without separation).
    let work_dir = std::env::temp_dir().join(format!(
        "gva_transcribe_{}_{}",
        std::process::id(),
        &sha256[..12]
    ));
    let lead_model = (separator.is_some() && request.guitar && split_enabled())
        .then(separation::find_lead_rhythm)
        .flatten();
    let vocal_model = separator.as_ref().filter(|_| request.others).and_then(separation::karaoke::for_transcription);
    let (guitar_stem, guitar_stereo, lead_split, bass_stem, drums_audio, other_stems, separation_name) = match &separator {
        Some(separator) => {
            let (base, share) = Stage::Separating.span(true);
            // The lead/rhythm stage gets the last fifth of the span.
            // The second stages (lead/rhythm guitar, lead/backing vocals)
            // share the last fifth of the span.
            let second_stages = lead_model.is_some() as usize + vocal_model.is_some() as usize;
            let first = if second_stages > 0 { 0.8 } else { 1.0 };
            let stage_share = (1.0 - first) / second_stages.max(1) as f32;
            let stems = separation::vocal_isolation::separate_for_tracks(
                separator,
                &request.audio_path,
                &work_dir,
                request.others,
                &mut |p| {
                    progress(Progress {
                        stage: Stage::Separating,
                        overall: base + share * first * p,
                    })
                },
                cancel,
            );
            let stems = match stems {
                Ok(s) => s,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&work_dir);
                    return Err(e);
                }
            };
            // Each stem is an instrument of the song only when it plays
            // loud enough for long enough (`presence`); otherwise it holds
            // bleed and gets no track.
            let guitar = if request.guitar {
                Some(Mono::load(&stems.path("guitar"))?).filter(|g| stem_present("guitar", g, &mix))
            } else {
                None
            };
            let guitar_stereo = if guitar.is_some() {
                crate::backend::audio_file::decode_file_stereo(&stems.path("guitar")).ok()
            } else {
                None
            };
            // Lead and rhythm guitar, when the model is installed. A
            // failure only costs the split: the guitar stem is still there.
            let lead_split = match (&lead_model, &guitar_stereo) {
                (Some(model), Some(guitar)) if !guitar.mono_source => {
                    let split = separation::split_lead(
                        model,
                        &stems.path("guitar"),
                        &work_dir,
                        &mut |p| {
                            progress(Progress {
                                stage: Stage::Separating,
                                overall: base + share * (first + stage_share * p),
                            })
                        },
                        cancel,
                    );
                    if cancel.load(Ordering::Relaxed) {
                        let _ = std::fs::remove_dir_all(&work_dir);
                        return Err("cancelado".into());
                    }
                    match split.and_then(|path| crate::backend::audio_file::decode_file_stereo(&path)) {
                        Ok(lead) => LeadSplit::new(guitar, lead),
                        Err(e) => {
                            log::warn!("lead/rhythm split failed, using the pan split only: {e}");
                            None
                        }
                    }
                }
                _ => None,
            };
            let bass = if request.bass {
                Some(Mono::load(&stems.path("bass"))?).filter(|b| stem_present("bass", b, &mix))
            } else {
                None
            };
            // Loaded whatever the request: the beat tracker listens to it.
            let drums = Mono::load(&stems.path("drums")).ok();
            // Only stems loud enough to be a part (absent instruments come
            // out as silence or bleed).
            let mut others: Vec<OtherPart> = if request.others {
                others::OtherStem::ALL
                    .into_iter()
                    .filter_map(|o| Mono::load(&stems.path(o.stem())).ok().map(|m| (o, m)))
                    .filter(|(o, m)| stem_present(o.stem(), m, &mix))
                    .map(|(stem, audio)| OtherPart { stem, audio, label: stem.stem().to_string(), name: None })
                    .collect()
            } else {
                Vec::new()
            };
            // Lead and backing vocals, when the model is installed
            // (`MIN_BACKING_SHARE` decides whether there are backing vocals).
            let mut vocal_recipe = None;
            if let Some(model) = &vocal_model
                && let Some(k) = others.iter().position(|p| p.stem == others::OtherStem::Vocals)
            {
                let start = first + stage_share * lead_model.is_some() as usize as f32;
                let split = model.split(&stems, &work_dir, &mut |p| {
                    progress(Progress { stage: Stage::Separating, overall: base + share * (start + stage_share * p) })
                }, cancel);
                if cancel.load(Ordering::Relaxed) {
                    let _ = std::fs::remove_dir_all(&work_dir);
                    return Err("cancelado".into());
                }
                match split {
                    Ok(Some((lead, backing, recipe))) => {
                        others[k] = OtherPart { stem: others::OtherStem::Vocals, audio: lead, label: "vocals (lead)".into(), name: Some("Voz 1 (IA)".into()) };
                        others.insert(k + 1, OtherPart { stem: others::OtherStem::Vocals, audio: backing, label: "vocals (backing)".into(), name: Some("Voz 2 (IA)".into()) });
                        vocal_recipe = Some(recipe);
                    }
                    Ok(None) => {}
                    Err(e) => log::warn!("lead/backing vocals split failed, keeping one vocal track: {e}"),
                }
            }
            let _ = std::fs::remove_dir_all(&work_dir);
            let mut name = match (&lead_split, &lead_model) {
                (Some(_), Some(model)) => format!("{} + {}", separator.name(), model.name()),
                _ => separator.name(),
            };
            stems.record_recipe(&mut name);
            if let Some(recipe) = vocal_recipe {
                name = format!("{name} + {recipe}");
            }
            (guitar, guitar_stereo, lead_split, bass, drums, others, name)
        }
        None => (None, None, None, None, None, Vec::new(), String::new()),
    };
    // Without separation there is no stem to measure: guitar and bass come
    // from the mix.
    let guitar_audio = if separating { guitar_stem.as_ref() } else { request.guitar.then_some(&mix) };
    let bass_audio = if separating { bass_stem.as_ref() } else { request.bass.then_some(&mix) };
    let drums_present = request.drums
        && separating
        && drums_audio.as_ref().is_some_and(|d| stem_present("drums", d, &mix));
    check(cancel)?;

    report(progress, Stage::Beats, 0.0);
    let get_rhythm = || track_rhythm(&mix, drums_audio.as_ref(), cancel);
    #[cfg(test)]
    let get_rhythm = || eval_cached_exports::rhythm(&sha256, &mix, &request.audio_path, get_rhythm);
    let rhythm = get_rhythm()?;
    check(cancel)?;

    // Both benchmarked parts passed through the second separator. Do not
    // change an unsplit stem or pan fallback just because a separator exists.
    let guitar_engine = guitar_engine(request.guitar_model, lead_split.is_some());
    let whole_guitar_engine = self::guitar_engine(request.guitar_model, false);
    let bass_engine = Engine::BasicPitch(NoteParams::bass());
    let guitar_parts = match guitar_audio {
        Some(audio) => transcribe_guitars(
            audio,
            guitar_stereo.as_ref(),
            lead_split.as_ref(),
            &guitar_engine,
            &whole_guitar_engine,
            separating,
            progress,
            cancel,
        )?,
        None => Vec::new(),
    };
    let guitar_notes: Vec<NoteEstimate> = guitar_parts
        .iter()
        .flat_map(|p| p.notes.iter().copied())
        .collect();
    let mut bass_notes = match bass_audio {
        Some(audio) => {
            transcribe_stem(
                audio,
                &bass_engine,
                Stage::Bass,
                separating,
                progress,
                cancel,
            )?
            .0
        }
        None => Vec::new(),
    };
    // Kick, snare and hi-hat from the drum stem, when the song has drums.
    let drum_hits = match &drums_audio {
        Some(d) if drums_present => {
            report(progress, Stage::Drums, 0.0);
            let hits = drums::transcribe(&d.samples, d.rate, cancel).ok_or_else(|| "cancelado".to_string())?;
            report(progress, Stage::Drums, 1.0);
            if hits.len() >= drums::MIN_HITS { hits } else { Vec::new() }
        }
        _ => Vec::new(),
    };
    if !separating && request.guitar && request.bass {
        // From the mix, the bass part is the lowest line: drop what the
        // guitar transcription already explains an octave or more up.
        bass_notes.retain(|n| n.pitch < 48);
    }
    // Piano, other and vocals stems that hold a part.
    // (index into `other_stems`, notes)
    let mut other_parts: Vec<(usize, Vec<NoteEstimate>)> = Vec::new();
    let count = other_stems.len();
    for (k, part) in other_stems.iter().enumerate() {
        let mut sub = part_progress(progress, separating, k, count);
        let (notes, _) = transcribe_stem(
            &part.audio,
            &Engine::BasicPitch(part.stem.note_params()),
            Stage::Others,
            separating,
            &mut sub,
            cancel,
        )?;
        let notes = match part.stem {
            others::OtherStem::Vocals => others::monophonic(notes),
            _ => others::drop_bleed(notes, &[&guitar_notes, &bass_notes]),
        };
        // Backing vocals that sing what the lead sings are its bleed.
        let same_as_lead = part.stem == others::OtherStem::Vocals
            && other_parts.iter().any(|(j, n)| {
                other_stems[*j].stem == others::OtherStem::Vocals
                    && (agreement(n, &notes) >= SAME_PART_F1 || agreement(&notes, n) >= SAME_PART_F1)
            });
        if notes.len() >= others::MIN_NOTES && !same_as_lead {
            other_parts.push((k, notes));
        }
    }
    // A lone vocal part keeps the plain name.
    let vocal_parts = other_parts.iter().filter(|(k, _)| other_stems[*k].stem == others::OtherStem::Vocals).count();
    if guitar_notes.is_empty() && bass_notes.is_empty() && drum_hits.is_empty() && other_parts.is_empty() {
        return Err(tr("no notes were detected in the audio", "nenhuma nota foi detectada no áudio").into());
    }

    report(progress, Stage::Saving, 0.0);
    let all: Vec<&NoteEstimate> = guitar_notes
        .iter()
        .chain(&bass_notes)
        .chain(&drum_hits)
        .chain(other_parts.iter().flat_map(|(_, n)| n))
        .collect();
    let first = all.iter().map(|n| n.start).fold(f64::MAX, f64::min);
    let last = all.iter().map(|n| n.end).fold(0.0, f64::max);
    let (times, bar_beats) =
        beats::bar_grid(&rhythm.beats, &rhythm.downbeats, first, last, rhythm.bpm);
    let grid = arrange::BeatGrid { times, bar_beats };
    let quantize_params = arrange::QuantizeParams::default();

    let mut tracks = Vec::new();
    let mut infos = Vec::new();
    // Each track's isolated audio (with separation), saved with the tab.
    let mut track_audio: Vec<Option<&Mono>> = Vec::new();
    let stem_name = |stem: &str| {
        if separating {
            stem.to_string()
        } else {
            "mix".to_string()
        }
    };
    let names = guitar_track_names(&guitar_parts);
    let fingering_model = match request.fingering {
        fingering_net::Fingering::Learned => fingering_net::find_model(),
        fingering_net::Fingering::Viterbi => None,
    };
    let mut fingering_engine = fingering_net::VITERBI_ENGINE_NAME;
    // (guitar part index, track name), for the tone stage.
    let mut part_tracks: Vec<(usize, String)> = Vec::new();
    for (k, part) in guitar_parts.iter().enumerate() {
        if part.notes.is_empty() {
            continue;
        }
        let mut spec = arrange::guitar_spec(&part.notes);
        #[cfg(test)]
        if eval_cached_exports::stock_control() {
            spec = arrange::percentile_guitar_spec(&part.notes);
        }
        if let Some(name) = &names[k] {
            spec.name = name.clone();
        }
        let quantized = arrange::quantize(
            &part.notes,
            &part.techniques,
            &grid,
            spec.max_notes,
            &quantize_params,
        );
        let (frets, engine) =
            fret_guitar(fingering_model.as_deref(), &quantized.events, &spec, &grid);
        if engine == fingering_net::ENGINE_NAME {
            fingering_engine = engine;
        }
        let notes = frets.iter().map(Vec::len).sum();
        tracks.push(arrange::build_track(&spec, &quantized, &frets, &grid));
        // A rhythm stem part only comes with a lead part (`transcribe_guitars`).
        let rhythm_stem = guitar_parts.iter().any(|p| p.lead);
        let stem = match (part.lead, part.side) {
            (true, _) => format!("{} (solo)", stem_name("guitar")),
            (false, Some(side)) if rhythm_stem => format!("{} (base {})", stem_name("guitar"), side.label()),
            (false, Some(side)) => format!("{} ({})", stem_name("guitar"), side.label()),
            (false, None) if rhythm_stem => format!("{} (base)", stem_name("guitar")),
            (false, None) => stem_name("guitar"),
        };
        part_tracks.push((k, spec.name.clone()));
        infos.push(TrackInfo {
            name: spec.name,
            stem,
            tuning_name: spec.tuning_name,
            notes,
            audio: None,
        });
        track_audio.push(separating.then_some(&part.audio));
    }
    if !bass_notes.is_empty() {
        let spec = arrange::bass_spec(&bass_notes);
        let quantized =
            arrange::quantize(&bass_notes, &[], &grid, spec.max_notes, &quantize_params);
        let frets = arrange::fret_events(&quantized.events, &spec);
        let notes = frets.iter().map(Vec::len).sum();
        tracks.push(arrange::build_track(&spec, &quantized, &frets, &grid));
        infos.push(TrackInfo {
            name: spec.name,
            stem: stem_name("bass"),
            tuning_name: spec.tuning_name,
            notes,
            audio: None,
        });
        track_audio.push(bass_stem.as_ref());
    }
    if !drum_hits.is_empty() {
        let spec = arrange::drum_spec();
        let quantized = arrange::quantize(&drum_hits, &[], &grid, spec.max_notes, &quantize_params);
        let frets = arrange::fret_unfretted(&quantized.events, &spec);
        let count = frets.iter().map(Vec::len).sum();
        let mut track = arrange::build_track(&spec, &quantized, &frets, &grid);
        track.percussion = true;
        tracks.push(track);
        infos.push(TrackInfo {
            name: spec.name,
            stem: "drums".into(),
            tuning_name: spec.tuning_name,
            notes: count,
            audio: None,
        });
        track_audio.push(drums_audio.as_ref());
    }
    for (k, notes) in &other_parts {
        let part = &other_stems[*k];
        let stem = &part.stem;
        let mut spec = match stem {
            others::OtherStem::Vocals => arrange::voice_spec(),
            _ => arrange::keys_spec(stem.track_name(), stem.program()),
        };
        if let Some(name) = part.name.as_ref().filter(|_| vocal_parts > 1 || *stem != others::OtherStem::Vocals) {
            spec.name = name.clone();
        }
        let quantized = arrange::quantize(notes, &[], &grid, spec.max_notes, &quantize_params);
        let frets = arrange::fret_unfretted(&quantized.events, &spec);
        let count = frets.iter().map(Vec::len).sum();
        tracks.push(arrange::build_track(&spec, &quantized, &frets, &grid));
        infos.push(TrackInfo {
            name: spec.name,
            stem: part.label.clone(),
            tuning_name: spec.tuning_name,
            notes: count,
            audio: None,
        });
        track_audio.push(Some(&part.audio));
    }
    let score = arrange::build_score(&request.title, &request.artist, &grid, tracks);

    let mut metadata = TabMetadata {
        version: METADATA_VERSION,
        title: request.title.clone(),
        artist: request.artist.clone(),
        origin: "transcription".into(),
        created_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        source: SourceAudio {
            file_name: request
                .audio_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: std::fs::canonicalize(&request.audio_path)
                .ok()
                .or_else(|| Some(request.audio_path.clone())),
            sha256,
            duration_secs: duration,
            youtube_id: request.youtube_video_id.clone(),
        },
        separation: separation_name,
        transcription: {
            let mut engines = Vec::new();
            if !guitar_parts.is_empty() {
                engines.push(guitar_engine.name());
            }
            if (!bass_notes.is_empty() || !other_parts.is_empty()) && !engines.contains(&bass_engine.name()) {
                engines.push(bass_engine.name());
            }
            let techniques = if !guitar_parts.is_empty() && techniques_enabled() {
                "; techniques: basic-pitch contour rules"
            } else {
                ""
            };
            let fingering = if !guitar_parts.is_empty() {
                format!("; fingering: {fingering_engine}")
            } else {
                String::new()
            };
            let drums = if drum_hits.is_empty() { "" } else { "; drums: nmf with learned templates (kick/snare/hi-hat)" };
            format!(
                "{}; beats: {}{techniques}{fingering}{drums}",
                engines.join(" + "),
                rhythm.engine
            )
        },
        app_version: env!("CARGO_PKG_VERSION").into(),
        tracks: infos,
        tempo_bpm: rhythm.bpm,
        bar_audio_secs: grid.bar_starts(),
        spotify_track_id: request.spotify_track_id.clone(),
    };
    let audio: Vec<Option<repository::TrackAudio>> = track_audio
        .iter()
        .map(|a| a.map(|m| repository::TrackAudio { samples: &m.samples, sample_rate: m.rate }))
        .collect();
    let tab_path = repository::save_with_audio(&request.output_dir, &score, &mut metadata, &audio)?;
    report(progress, Stage::Saving, 1.0);
    let mut tone_presets = Vec::new();
    if request.tone && separating {
        let count = part_tracks.len();
        for (i, (k, track)) in part_tracks.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelado".into());
            }
            report(progress, Stage::Tone, i as f32 / count.max(1) as f32);
            let part = &guitar_parts[*k];
            let audio = part.audio.at(crate::backend::offline::RENDER_RATE);
            let estimate = crate::tone::estimate_from_transcription(
                &audio,
                &part.notes,
                request.guitar_colour.as_ref(),
                &crate::tone::Options::default(),
            );
            match crate::tone::save_presets(&estimate, &request.title, &request.artist, track) {
                Ok(paths) => tone_presets.extend(paths.into_iter().map(|p| (track.clone(), p))),
                Err(e) => log::warn!("tone preset for {track}: {e}"),
            }
        }
        report(progress, Stage::Tone, 1.0);
    }
    Ok(Output {
        tab_path,
        metadata,
        score,
        replaced,
        guitar_notes: guitar_parts
            .first()
            .map(|p| p.notes.clone())
            .unwrap_or_default(),
        guitar_techniques: guitar_parts
            .into_iter()
            .next()
            .map(|p| p.techniques)
            .unwrap_or_default(),
        tone_presets,
    })
}

/// Track names of the guitar parts (`None`: the single guitar keeps
/// [`arrange::guitar_spec`]'s name). Without a lead stem, the most chorded
/// part is the rhythm guitar and the next the solo, as the parts come
/// sorted; with one, the lead part is the solo and every other part a
/// rhythm guitar. Stored in the tab: never translated.
fn guitar_track_names(parts: &[GuitarPart]) -> Vec<Option<String>> {
    if parts.len() <= 1 {
        return vec![None; parts.len()];
    }
    if parts.iter().any(|p| p.lead) {
        // Several rhythm guitars are numbered from 1.
        let rhythm_parts = parts.iter().filter(|p| !p.lead).count();
        let mut rhythm = 0;
        return parts
            .iter()
            .map(|p| {
                Some(if p.lead {
                    "Guitarra solo (IA)".to_string()
                } else if rhythm_parts == 1 {
                    "Guitarra base (IA)".to_string()
                } else {
                    rhythm += 1;
                    format!("Guitarra base {rhythm} (IA)")
                })
            })
            .collect();
    }
    (0..parts.len())
        .map(|k| {
            Some(match k {
                0 => "Guitarra base (IA)".into(),
                1 => "Guitarra solo (IA)".into(),
                k => format!("Guitarra {} (IA)", k + 1),
            })
        })
        .collect()
}

/// Strings and frets of one guitar part: the learned tagger at `model`
/// when given and the tuning has six strings, else (or when it fails) the
/// Viterbi. Returns the fingering engine that ran.
fn fret_guitar(
    model: Option<&Path>,
    events: &[arrange::GridEvent],
    spec: &arrange::InstrumentSpec,
    grid: &arrange::BeatGrid,
) -> (Vec<Vec<arrange::FrettedNote>>, &'static str) {
    if let Some(path) = model.filter(|_| fingering_net::supports(spec)) {
        let ends: Vec<f64> = events.iter().map(|e| grid.tick_secs(e.end_tick)).collect();
        match fingering_net::fret_events(path, events, &ends, spec) {
            Ok(frets) => return (frets, fingering_net::ENGINE_NAME),
            Err(e) => log::warn!("learned fingering failed, using the Viterbi: {e}"),
        }
    }
    (
        arrange::fret_events(events, spec),
        fingering_net::VITERBI_ENGINE_NAME,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_rhythm_guitars_are_numbered_from_one() {
        let part = |lead: bool| GuitarPart {
            audio: Mono { samples: Vec::new(), rate: 44_100 },
            notes: Vec::new(),
            techniques: Vec::new(),
            side: None,
            share: 0.5,
            lead,
        };
        let names = |parts: Vec<GuitarPart>| guitar_track_names(&parts).into_iter().map(|n| n.unwrap_or_default()).collect::<Vec<_>>();
        assert_eq!(names(vec![part(false), part(true)]), ["Guitarra base (IA)", "Guitarra solo (IA)"]);
        assert_eq!(
            names(vec![part(false), part(false), part(true)]),
            ["Guitarra base 1 (IA)", "Guitarra base 2 (IA)", "Guitarra solo (IA)"]
        );
    }

    #[test]
    fn guesses_artist_and_title_from_file_names() {
        let g = |s: &str| guess_artist_title(Path::new(s));
        assert_eq!(
            g("/m/Metallica - One.mp3"),
            ("Metallica".into(), "One".into())
        );
        assert_eq!(
            g("/m/03 - Legião Urbana - Tempo Perdido.flac"),
            ("Legião Urbana".into(), "Tempo Perdido".into())
        );
        assert_eq!(g("/m/song_name.wav"), (String::new(), "song name".into()));
        assert_eq!(g("/m/1979.mp3"), (String::new(), "1979".into()));
    }

    #[test]
    fn echoes_of_one_part_agree_and_different_parts_do_not() {
        let line = |offset: f64, base: u8| -> Vec<NoteEstimate> {
            (0..40)
                .map(|i| NoteEstimate {
                    start: offset + i as f64 * 0.25,
                    end: offset + i as f64 * 0.25 + 0.2,
                    pitch: base + (i * 5 % 12) as u8,
                    amplitude: 0.8,
                })
                .collect()
        };
        let dry = line(1.0, 52);
        assert!(agreement(&dry, &line(1.0, 52)) > 0.99);
        // A 330 ms echo (a stereo delay) is the same guitar.
        assert!(agreement(&dry, &line(1.33, 52)) > 0.9);
        // Another part: a different line on other pitches.
        assert!(agreement(&dry, &line(1.1, 60)) < SAME_PART_F1);
    }

    #[test]
    fn weak_simultaneous_detections_are_pruned() {
        let n = |pitch, amplitude| NoteEstimate {
            start: 1.0,
            end: 2.0,
            pitch,
            amplitude,
        };
        let kept = prune_weak(vec![n(40, 0.8), n(47, 0.5), n(64, 0.1)], 0.25, 1.0);
        assert_eq!(
            kept.iter().map(|k| k.pitch).collect::<Vec<_>>(),
            vec![40, 47]
        );
        // A quieter octave above a note is an overtone; a louder one stays.
        let octave = prune_weak(vec![n(40, 0.8), n(52, 0.5)], 0.25, 1.0);
        assert_eq!(octave.len(), 1);
        let doubled = prune_weak(vec![n(40, 0.5), n(52, 0.8)], 0.25, 1.0);
        assert_eq!(doubled.len(), 2);
    }

    /// Drum hits become a GP5 percussion track that reads back as drums,
    /// with the GM keys as frets.
    #[test]
    fn drum_hits_round_trip_as_a_percussion_track() {
        let grid = arrange::BeatGrid::uniform((0..=16).map(|b| b as f64 * 0.5).collect(), 4);
        let hit = |t: f64, key: u8| NoteEstimate { start: t, end: t + 0.1, pitch: key, amplitude: 0.8 };
        let mut hits = Vec::new();
        for beat in 0..16 {
            let t = beat as f64 * 0.5;
            hits.push(hit(t, drums::HI_HAT));
            hits.push(hit(t, if beat % 2 == 0 { drums::KICK } else { drums::SNARE }));
        }
        let spec = arrange::drum_spec();
        let quantized = arrange::quantize(&hits, &[], &grid, spec.max_notes, &arrange::QuantizeParams::default());
        let frets = arrange::fret_unfretted(&quantized.events, &spec);
        let mut track = arrange::build_track(&spec, &quantized, &frets, &grid);
        track.percussion = true;
        let score = arrange::build_score("t", "a", &grid, vec![track]);
        let bytes = crate::shared::tab::export::score_to_gp5(&score).unwrap();
        let back = crate::shared::tab::import::load_score_bytes(&bytes, Some("gp5")).unwrap();
        let drums = &back.tracks[0];
        assert!(drums.percussion, "read back as drums");
        let keys: Vec<i16> = drums
            .bars
            .iter()
            .flat_map(|b| b.voices[0].iter().flat_map(|beat| beat.notes.iter().map(|n| n.fret)))
            .collect();
        assert_eq!(keys.len(), 32, "{keys:?}");
        assert_eq!(keys.iter().filter(|k| **k == drums::KICK as i16).count(), 8);
        assert_eq!(keys.iter().filter(|k| **k == drums::SNARE as i16).count(), 8);
    }

    #[test]
    fn stage_spans_cover_the_whole_job() {
        for separating in [false, true] {
            let (save, save_share) = Stage::Saving.span(separating);
            let (tone, tone_share) = Stage::Tone.span(separating);
            assert!((save + save_share - tone).abs() < 1e-6);
            assert!((tone + tone_share - 1.0).abs() < 1e-6);
            let (ob, os) = Stage::Others.span(separating);
            assert!((ob + os - save).abs() < 1e-6);
            let (db, ds) = Stage::Drums.span(separating);
            assert!((db + ds - ob).abs() < 1e-6);
            let (base, share) = Stage::Bass.span(separating);
            assert!((base + share - db).abs() < 1e-6);
            let (tb, ts) = Stage::Techniques.span(separating);
            assert!((tb + ts - base).abs() < 1e-6);
            let (gb, gs) = Stage::Guitar.span(separating);
            assert!((gb + gs - tb).abs() < 1e-6);
        }
    }

    /// End-to-end: a synthetic guitar riff written to WAV comes back as a
    /// tab with the right notes, saved in a repository folder.
    #[test]
    fn transcribes_a_wav_into_the_repository() {
        let dir = std::env::temp_dir().join(format!("gva_transcribe_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("Band - Riff.wav");
        // 100 BPM, quarter notes A2 C3 D3 E3 repeated over 4 bars, with a
        // low click on each beat so the beat tracker has something to lock to.
        let sr = 22_050u32;
        let beat = 0.6;
        let pitches = [45u8, 48, 50, 52];
        let total = (beat * 17.0 * sr as f64) as usize;
        let mut samples = vec![0f32; total];
        for b in 0..16 {
            let start = ((0.5 + b as f64 * beat) * sr as f64) as usize;
            let f = 440.0 * 2f64.powf((pitches[b % 4] as f64 - 69.0) / 12.0);
            for i in 0..((beat * sr as f64) as usize).min(total - start) {
                let t = i as f64 / sr as f64;
                let mut v = 0.0;
                for h in 1..=6 {
                    v += (std::f64::consts::TAU * f * h as f64 * t).sin() / h as f64;
                }
                let click = if t < 0.02 {
                    (std::f64::consts::TAU * 2500.0 * t).sin() * 0.3
                } else {
                    0.0
                };
                samples[start + i] += (0.25 * (-t * 3.0).exp() * v + click) as f32;
            }
        }
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
        for s in &samples {
            writer
                .write_sample((s.clamp(-1.0, 1.0) * 32000.0) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();

        let (artist, title) = guess_artist_title(&wav);
        let request = Request {
            audio_path: wav.clone(),
            title,
            artist,
            separate: false,
            guitar_model: Default::default(),
            fingering: Default::default(),
            tone: false,
            guitar_colour: None,
            guitar: true,
            bass: false,
            drums: false,
            others: false,
            output_dir: dir.join("repo"),
            spotify_track_id: Some("abc".into()),
            youtube_video_id: None,
        };
        let mut last = 0.0;
        let output = run(
            &request,
            &mut |p| {
                assert!(p.overall + 1e-6 >= last, "progress went back");
                last = p.overall;
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(output.tab_path.ends_with("Band - Riff.gp5"));
        let meta = repository::load_metadata(&output.tab_path).unwrap();
        assert_eq!(meta.spotify_track_id.as_deref(), Some("abc"));
        // 100 BPM, or its double: Beat This! final0 counts this short
        // synthetic riff in eighths (eval_guitarset also accepts a tempo
        // octave). The notes below are checked either way.
        assert!(
            [100.0, 200.0]
                .iter()
                .any(|bpm| (meta.tempo_bpm - bpm).abs() < 3.0 * bpm / 100.0),
            "tempo {}",
            meta.tempo_bpm
        );

        let score = crate::shared::tab::import::load_score_file(&output.tab_path).unwrap();
        let track = &score.tracks[0];
        let played: Vec<u8> = track
            .bars
            .iter()
            .flat_map(|b| b.voices[0].iter())
            .filter(|beat| beat.notes.iter().any(|n| !n.tie))
            .flat_map(|beat| {
                beat.notes
                    .iter()
                    .map(|n| track.tuning[n.string as usize - 1] + n.fret as u8)
            })
            .collect();
        let expected: Vec<u8> = (0..16).map(|b| pitches[b % 4]).collect();
        // Longest common subsequence: tolerates an extra or missing note.
        let mut lcs = vec![vec![0usize; played.len() + 1]; expected.len() + 1];
        for i in 0..expected.len() {
            for j in 0..played.len() {
                lcs[i + 1][j + 1] = if expected[i] == played[j] {
                    lcs[i][j] + 1
                } else {
                    lcs[i][j + 1].max(lcs[i + 1][j])
                };
            }
        }
        let hits = lcs[expected.len()][played.len()];
        assert!(
            hits >= 14 && played.len() <= 18,
            "expected {expected:?}, got {played:?}"
        );
        // The riff starts on bar 1 (no empty pickup bar before it).
        assert!(track.bars[0].voices[0].iter().any(|b| !b.notes.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }


}
