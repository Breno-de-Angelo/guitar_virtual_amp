use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    io::{BufReader, ErrorKind},
    path::Path,
    sync::{Arc, LazyLock, Mutex, Weak},
};

use crate::{
    backend::{dsp::convolution::PartitionedConvolver, pedals::pedal::Pedal},
    shared::{i18n::tr, pedals::{CabinetParams, PedalDescription}},
};

/// FFT partition size used by the `PartitionedConvolver`. Bounds this pedal's
/// self-inflicted latency to one block (~21ms at 48kHz) regardless of IR length.
const BLOCK_SIZE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IrError {
    NotFound,
    Unreadable,
    NonUtf8Path,
    InvalidHeader,
    Unsupported,
    Empty,
    InvalidSamples,
    NonFinite,
}

impl IrError {
    pub(crate) fn message(self, path: &Path) -> String {
        let reason = match self {
            Self::NotFound => tr("file not found", "arquivo não encontrado"),
            Self::Unreadable => tr("not a readable file", "não é um arquivo legível"),
            Self::NonUtf8Path => tr("the path is not valid UTF-8", "o caminho não é UTF-8 válido"),
            Self::InvalidHeader => tr("invalid WAV header", "cabeçalho WAV inválido"),
            Self::Unsupported => tr("unsupported WAV format", "formato WAV não suportado"),
            Self::Empty => tr("the WAV contains no audio frames", "o WAV não contém amostras de áudio"),
            Self::InvalidSamples => tr("truncated or invalid WAV samples", "amostras WAV truncadas ou inválidas"),
            Self::NonFinite => tr("the WAV contains NaN or infinity", "o WAV contém NaN ou infinito"),
        };
        let file = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        crate::trf!("Cannot load IR ‘{file}’: {reason}", "Não foi possível carregar a IR ‘{file}’: {reason}")
    }
}

type DecodedIr = Result<Vec<f32>, IrError>;

/// Decode complete frames or fail the *whole* IR. In particular, don't trust
/// a WAV's declared sample count to reserve memory or skip read errors all the
/// way to its claimed end. There is no new duration limit or resampling.
fn load_ir_mono(path: &Path) -> DecodedIr {
    let io_error = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => IrError::NotFound,
        _ => IrError::Unreadable,
    };
    if !path.metadata().map_err(io_error)?.is_file() {
        return Err(IrError::Unreadable);
    }
    let file = std::fs::File::open(path).map_err(io_error)?;
    let reader = hound::WavReader::new(BufReader::new(file)).map_err(|e| match e {
        hound::Error::Unsupported => IrError::Unsupported,
        _ => IrError::InvalidHeader,
    })?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        return Err(IrError::InvalidHeader);
    }
    let channels = usize::from(spec.channels);
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => downmix(reader.into_samples::<f32>(), channels),
        (hound::SampleFormat::Int, bits @ (8 | 16 | 24 | 32)) => {
            let scale = (1_u32 << (bits - 1)) as f32;
            downmix(reader.into_samples::<i32>().map(|s| s.map(|s| s as f32 / scale)), channels)
        }
        _ => Err(IrError::Unsupported),
    }
}

fn downmix(samples: impl Iterator<Item = hound::Result<f32>>, channels: usize) -> DecodedIr {
    let mut mono = Vec::new();
    let mut sum = 0.0_f64;
    let mut n = 0;
    for sample in samples {
        let sample = sample.map_err(|e| match e {
            hound::Error::TooWide | hound::Error::Unsupported => IrError::Unsupported,
            _ => IrError::InvalidSamples,
        })?;
        if !sample.is_finite() {
            return Err(IrError::NonFinite);
        }
        sum += f64::from(sample);
        n += 1;
        if n == channels {
            mono.push((sum / channels as f64) as f32);
            sum = 0.0;
            n = 0;
        }
    }
    if n != 0 {
        Err(IrError::InvalidSamples)
    } else if mono.is_empty() {
        Err(IrError::Empty)
    } else {
        Ok(mono)
    }
}

// The UI owns snapshots for its active paths. The audio constructor can borrow
// the exact validated result (including failure) through a weak index. No lock
// covers decoding, dropping sample buffers, FFT setup or sample processing.
thread_local! {
    static UI_FILES: RefCell<HashMap<String, Arc<DecodedIr>>> = RefCell::new(HashMap::new());
}
static AUDIO_FILES: LazyLock<Mutex<HashMap<String, Weak<DecodedIr>>>> = LazyLock::new(Mutex::default);

fn publish(path: &str, decoded: DecodedIr) {
    let file = Arc::new(decoded);
    AUDIO_FILES.lock().unwrap().insert(path.to_owned(), Arc::downgrade(&file));
    UI_FILES.with_borrow_mut(|files| files.insert(path.to_owned(), file));
}

/// Check a staged download without publishing a snapshot under its temporary name.
pub(crate) fn validate_ir(path: &Path) -> Result<(), IrError> {
    load_ir_mono(path).map(drop)
}

/// A picker/drop/re-download is an explicit retry, even at the same path.
/// Publish only success: a failed replacement must not displace a good IR.
pub(crate) fn select_ir(path: &Path) -> Result<&str, IrError> {
    let name = path.to_str().ok_or(IrError::NonUtf8Path)?;
    let samples = load_ir_mono(path)?;
    publish(name, Ok(samples));
    Ok(name)
}

pub(crate) fn replace_ir(params: &mut CabinetParams, path: &Path) -> Result<(), IrError> {
    params.ir_path = Some(select_ir(path)?.to_owned());
    params.source = None;
    Ok(())
}

/// Called before publishing a UI chain (including preset restore). New paths
/// are decoded once; ordinary edits only consult the snapshot, even on error.
/// Report the first new failure once, not on every unrelated edit.
pub(crate) fn preload(paths: &[&str]) -> Option<String> {
    let mut first_error = None;
    for &path in paths {
        if !UI_FILES.with_borrow(|files| files.contains_key(path)) {
            let decoded = load_ir_mono(Path::new(path));
            if let Err(error) = &decoded && first_error.is_none() {
                first_error = Some(error.message(Path::new(path)));
            }
            publish(path, decoded);
        }
    }
    UI_FILES.with_borrow_mut(|files| files.retain(|path, _| paths.contains(&path.as_str())));
    AUDIO_FILES.lock().unwrap().retain(|_, file| file.strong_count() != 0);
    first_error
}

pub(crate) fn status(path: &str) -> Option<Result<(), IrError>> {
    UI_FILES.with_borrow(|files| files.get(path).map(|file| file.as_ref().as_ref().map(|_| ()).map_err(|&e| e)))
}

fn audio_file(path: &str) -> Option<Arc<DecodedIr>> {
    AUDIO_FILES.lock().unwrap().get(path)?.upgrade()
}

/// A cabinet/speaker impulse-response simulator. Loads a `.wav` IR (named by
/// `CabinetParams::ir_path`) and convolves the live signal against it via a
/// `PartitionedConvolver`.
///
/// `Pedal::apply_effect` is sample-at-a-time, but FFT convolution is inherently
/// block-based, so incoming samples are buffered into `input_buffer` until a
/// full `BLOCK_SIZE` block accumulates; that block is then convolved in one
/// shot and its output samples are drained one at a time from `output_queue`
/// on subsequent calls. This adds up to `BLOCK_SIZE` samples (~21ms at 48kHz)
/// of latency local to this pedal -- acceptable for a cabinet sim (not a
/// time-critical modulation effect), but worth flagging given this project's
/// overall latency-consciousness (see `capture.rs`'s own doc comments).
pub struct Cabinet {
    ir_path: Option<String>,
    snapshot: Weak<DecodedIr>,
    convolver: Option<PartitionedConvolver>,
    mix: f32,
    input_buffer: Vec<f32>,
    output_queue: VecDeque<i16>,
}

impl Cabinet {
    pub fn new(params: CabinetParams) -> Self {
        let file = params.ir_path.as_deref().map(|path| {
            // Offline/headless callers can construct a cabinet without a UI.
            audio_file(path).unwrap_or_else(|| Arc::new(load_ir_mono(Path::new(path))))
        });
        let convolver = file.as_deref().and_then(|ir| ir.as_ref().ok())
            .map(|ir| PartitionedConvolver::new(ir, BLOCK_SIZE));

        Self {
            ir_path: params.ir_path,
            snapshot: file.as_ref().map(Arc::downgrade).unwrap_or_default(),
            convolver,
            mix: params.mix,
            input_buffer: Vec::with_capacity(BLOCK_SIZE),
            output_queue: VecDeque::with_capacity(BLOCK_SIZE),
        }
    }
}

impl Pedal for Cabinet {
    fn update_in_place(&mut self, description: &PedalDescription) -> bool {
        let PedalDescription::Cabinet(params) = description else { return false };
        if params.ir_path != self.ir_path {
            return false;
        }
        // A successful explicit reload may replace the file at the *same* path.
        if let Some(file) = params.ir_path.as_deref().and_then(audio_file)
            && !Weak::ptr_eq(&self.snapshot, &Arc::downgrade(&file))
        {
            return false;
        }
        self.mix = params.mix;
        true
    }

    fn apply_effect(&mut self, input: i16) -> i16 {
        // No IR loaded: pass the signal through unchanged rather than silencing it.
        let Some(convolver) = &mut self.convolver else {
            return input;
        };

        self.input_buffer.push(input as f32 / 32768.0);

        if self.input_buffer.len() == BLOCK_SIZE {
            let wet_block = convolver.process_block(&self.input_buffer);
            for (&dry, &wet) in self.input_buffer.iter().zip(wet_block.iter()) {
                let mixed = dry * (1.0 - self.mix) + wet * self.mix;
                self.output_queue
                    .push_back((mixed * 32768.0).clamp(-32768.0, 32767.0) as i16);
            }
            self.input_buffer.clear();
        }

        // While the first block is still filling, there's nothing to emit yet.
        self.output_queue.pop_front().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::pedals::pedal::PedalChain,
        shared::pedals::{AmpParams, PedalInstance, Tone3000Source},
    };
    use std::{path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

    // Scratch data only. Reserve a unique path without truncating an existing
    // file, and remove it even if the test panics.
    struct Wav(PathBuf);

    impl Wav {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!("gva-cabinet-{}-{n}.wav", std::process::id()));
                match std::fs::File::create_new(&path) {
                    Ok(_) => return Self(path),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("cannot create scratch WAV: {e}"),
                }
            }
        }

        fn name(&self) -> &str {
            self.0.to_str().unwrap()
        }

        fn write<S: hound::Sample + Copy>(&self, channels: u16, bits: u16, format: hound::SampleFormat, samples: &[S]) {
            let spec = hound::WavSpec { channels, sample_rate: 44_100, bits_per_sample: bits, sample_format: format };
            let mut writer = hound::WavWriter::create(&self.0, spec).unwrap();
            for &s in samples {
                writer.write_sample(s).unwrap();
            }
            writer.finalize().unwrap();
        }
    }

    impl Drop for Wav {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn decodes_pcm_and_float_frames_without_resampling() {
        use hound::SampleFormat::{Float, Int};
        let wav = Wav::new();
        for bits in [8, 16, 24, 32] {
            let q = 1_i32 << (bits - 3);
            wav.write(2, bits, Int, &[2 * q, -q, -q, -q]);
            assert_eq!(load_ir_mono(&wav.0).unwrap(), [0.125, -0.25]);
        }
        wav.write(2, 32, Float, &[0.5_f32, 0.25, -0.125, -0.375]);
        assert_eq!(load_ir_mono(&wav.0).unwrap(), [0.375, -0.25]);
    }

    #[test]
    fn rejects_malformed_empty_truncated_and_nonfinite_wavs() {
        use hound::SampleFormat::{Float, Int};
        let wav = Wav::new();
        std::fs::write(&wav.0, b"not a WAV").unwrap();
        assert_eq!(load_ir_mono(&wav.0), Err(IrError::InvalidHeader));
        wav.write(1, 16, Int, &[] as &[i16]);
        assert_eq!(load_ir_mono(&wav.0), Err(IrError::Empty));
        wav.write(2, 16, Int, &[100_i16, 200, 300, 400]);
        let file = std::fs::OpenOptions::new().write(true).open(&wav.0).unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
        drop(file);
        assert_eq!(load_ir_mono(&wav.0), Err(IrError::InvalidSamples));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            wav.write(2, 32, Float, &[1.0, 0.5, bad, 0.25]);
            assert_eq!(load_ir_mono(&wav.0), Err(IrError::NonFinite));
        }
    }

    #[test]
    fn invalid_selection_preserves_path_mix_attribution_and_validated_audio() {
        let good = Wav::new();
        let bad = Wav::new();
        good.write(1, 16, hound::SampleFormat::Int, &[16_384_i16]);
        let mut params = CabinetParams::default();
        replace_ir(&mut params, &good.0).unwrap();
        params.mix = 0.5;
        params.source = Some(Tone3000Source {
            tone_id: 1, model_id: 2, tone_title: "Test IR".into(), model_name: "Test".into(),
            creator: "Test".into(), creator_username: "test".into(), gear: "cab".into(),
            format: "ir".into(), license: "cc0".into(), tone_url: String::new(), image_url: None,
        });
        let before = params.clone();
        assert_eq!(replace_ir(&mut params, &bad.0), Err(IrError::InvalidHeader));
        // The file on disk can also have been overwritten at the *same* name.
        std::fs::write(&good.0, b"corrupt replacement").unwrap();
        assert_eq!(replace_ir(&mut params, &good.0), Err(IrError::InvalidHeader));
        assert_eq!(params, before);
        assert!(preload(&[good.name()]).is_none());
        assert_eq!(status(good.name()), Some(Ok(())));
        let mut cabinet = Cabinet::new(params);
        let mut block = [8192; BLOCK_SIZE];
        cabinet.process_block(&mut block);
        assert!((i32::from(block[BLOCK_SIZE - 1]) - 6144).abs() <= 1);
    }

    #[test]
    fn invalid_preset_bypasses_until_explicit_retry_at_same_path() {
        let wav = Wav::new();
        let warning = preload(&[wav.name()]).expect("first preset load must report the invalid IR");
        assert!(warning.contains(wav.0.file_name().unwrap().to_str().unwrap()));
        assert_eq!(status(wav.name()), Some(Err(IrError::InvalidHeader)));
        let mut params = CabinetParams { ir_path: Some(wav.name().into()), ..Default::default() };
        let mut cabinet = Cabinet::new(params.clone());
        assert_eq!(cabinet.apply_effect(1234), 1234);

        wav.write(1, 16, hound::SampleFormat::Int, &[16_384_i16]);
        assert!(preload(&[wav.name()]).is_none()); // An unrelated edit is not an implicit retry.
        assert_eq!(status(wav.name()), Some(Err(IrError::InvalidHeader)));
        assert!(cabinet.update_in_place(&PedalDescription::Cabinet(params.clone())));
        replace_ir(&mut params, &wav.0).unwrap();
        assert_eq!(status(wav.name()), Some(Ok(())));
        assert!(!cabinet.update_in_place(&PedalDescription::Cabinet(params)));
        preload(&[]);
        assert_eq!(status(wav.name()), None);
    }

    #[test]
    fn warmed_cabinet_keeps_queue_partial_block_and_ir_tail_across_chain_edits() {
        let wav = Wav::new();
        let mut ir = vec![0.0_f32; BLOCK_SIZE + 1];
        ir[0] = 0.5;
        ir[BLOCK_SIZE] = 0.25;
        wav.write(1, 32, hound::SampleFormat::Float, &ir);
        let mut params = CabinetParams::default();
        replace_ir(&mut params, &wav.0).unwrap();
        let mut amp = PedalInstance::new(PedalDescription::Amp(AmpParams::default()));
        amp.enabled = false; // change its gain, but don't color the measured output
        let mut description = vec![PedalInstance::new(PedalDescription::Cabinet(params.clone())), amp];
        let mut chain = PedalChain::from_description(description.clone());
        let mut signal = vec![0_i16; 3 * BLOCK_SIZE];
        signal[20] = 8192;
        signal[BLOCK_SIZE + 1] = 4096;
        let (first, rest) = signal.split_at_mut(BLOCK_SIZE + 5);
        chain.process_block(first); // one queued block, five pending inputs and a convolution tail
        description[1].description = PedalDescription::Amp(AmpParams { gain: 2.0, ..Default::default() });
        chain.apply_description(description.clone());
        params.mix = 0.5;
        description[0].description = PedalDescription::Cabinet(params);
        chain.apply_description(description.clone());
        // Adding an unrelated (bypassed) pedal before the cabinet shifts its
        // index, but must not reopen the file or lose either block of audio.
        description.insert(0, description[1].clone());
        chain.apply_description(description);
        chain.process_block(rest);

        // The first block was mixed before the edit; later blocks use the new mix.
        let latency = BLOCK_SIZE - 1;
        for (sample, expected) in [(20, 4096), (BLOCK_SIZE + 1, 3072), (BLOCK_SIZE + 20, 1024)] {
            assert!((i32::from(signal[latency + sample]) - expected).abs() <= 1, "sample {sample}");
        }
    }

    #[test]
    fn mix_change_keeps_the_loaded_ir_and_pending_impulse() {
        let path = std::env::temp_dir().join(format!("gva-cabinet-mix-{}.wav", std::process::id()));
        let mut writer = hound::WavWriter::new(
            std::fs::File::create_new(&path).unwrap(),
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        writer.write_sample(0.5f32).unwrap();
        writer.finalize().unwrap();

        let params = CabinetParams {
            ir_path: Some(path.display().to_string()),
            ..Default::default()
        };
        let mut cabinet = Cabinet::new(params.clone());
        // A rebuild / second disk read now cannot reproduce the echo.
        std::fs::remove_file(path).unwrap();
        assert_eq!(cabinet.apply_effect(16_000), 0);
        let blended = CabinetParams { mix: 0.5, ..params };
        assert!(cabinet.update_in_place(&PedalDescription::Cabinet(blended)));
        for _ in 1..BLOCK_SIZE - 1 {
            assert_eq!(cabinet.apply_effect(0), 0);
        }
        // Dry 16000, wet 8000, even though the file is gone and the impulse
        // arrived BEFORE the update.
        assert!((cabinet.apply_effect(0) - 12_000).abs() <= 1);
        // Clearing / switching IRs still requests a fresh instance.
        assert!(!cabinet.update_in_place(&PedalDescription::Cabinet(CabinetParams::default())));
    }

    #[test]
    fn bypasses_input_unchanged_when_no_ir_loaded() {
        let mut cabinet = Cabinet::new(CabinetParams {
            ir_path: None,
            mix: 1.0,
            source: None,
        });

        for sample in [0i16, 1000, -1000, 32000, -32000] {
            assert_eq!(cabinet.apply_effect(sample), sample);
        }
    }

    #[test]
    fn missing_ir_file_falls_back_to_bypass() {
        let mut cabinet = Cabinet::new(CabinetParams {
            ir_path: Some("/nonexistent/path/to/ir.wav".to_string()),
            mix: 1.0,
            source: None,
        });

        assert_eq!(cabinet.apply_effect(1234), 1234);
    }
}
