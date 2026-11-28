//! Decodes backing-track audio files (mp3, ogg/vorbis, flac, wav, m4a/aac)
//! into memory with Symphonia, downmixed to mono `f32`.

use std::io::Cursor;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::shared::i18n::tr;
use crate::trf;

/// File extensions offered in the backing-track file picker.
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "ogg", "flac", "wav", "m4a", "aac"];

/// A fully decoded mono audio clip.
#[derive(Clone, Debug, Default)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl DecodedAudio {
    pub fn duration_secs(&self) -> f64 {
        self.samples.len() as f64 / self.sample_rate.max(1) as f64
    }

    /// Linearly interpolated sample at `secs` (0.0 outside the clip).
    pub fn sample_at(&self, secs: f64) -> f32 {
        if secs < 0.0 {
            return 0.0;
        }
        let pos = secs * self.sample_rate as f64;
        let idx = pos as usize;
        let Some(&a) = self.samples.get(idx) else {
            return 0.0;
        };
        let b = self.samples.get(idx + 1).copied().unwrap_or(0.0);
        let frac = (pos - idx as f64) as f32;
        a + (b - a) * frac
    }
}

pub fn decode_file(path: &Path) -> Result<DecodedAudio, String> {
    let file = std::fs::File::open(path).map_err(|e| trf!("Couldn't open the audio: {e}", "Não foi possível abrir o áudio: {e}"))?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_source(Box::new(file), hint, Layout::Mono).map(|(audio, _)| audio)
}

/// Left and right channels of a decoded file (both the same for mono
/// files; channels past the second are ignored).
#[derive(Clone, Debug, Default)]
pub struct DecodedStereo {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: u32,
    /// The file had a single channel.
    pub mono_source: bool,
}

/// Like [`decode_file`], keeping the first two channels apart.
pub fn decode_file_stereo(path: &Path) -> Result<DecodedStereo, String> {
    let file =
        std::fs::File::open(path).map_err(|e| trf!("Couldn't open the audio: {e}", "Não foi possível abrir o áudio: {e}"))?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let (left, right) = decode_source(Box::new(file), hint, Layout::Stereo)?;
    let right = right.unwrap_or_default();
    let mono_source = right.is_empty();
    Ok(DecodedStereo {
        right: if mono_source {
            left.samples.clone()
        } else {
            right
        },
        left: left.samples,
        sample_rate: left.sample_rate,
        mono_source,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    /// All channels averaged.
    Mono,
    /// Channel 0, and channel 1 apart (when there is one).
    Stereo,
}

/// Decodes in-memory audio (e.g. a Guitar Pro 8 embedded backing track).
pub fn decode_bytes(data: Vec<u8>) -> Result<DecodedAudio, String> {
    decode_source(Box::new(Cursor::new(data)), Hint::new(), Layout::Mono).map(|(audio, _)| audio)
}

/// Decodes `source`: the mono mix (or, for [`Layout::Stereo`], channel 0)
/// plus channel 1 for [`Layout::Stereo`] when the source has it.
fn decode_source(
    source: Box<dyn MediaSource>,
    hint: Hint,
    layout: Layout,
) -> Result<(DecodedAudio, Option<Vec<f32>>), String> {
    let stream = MediaSourceStream::new(source, Default::default());
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| trf!("Unsupported audio format: {e}", "Formato de áudio não suportado: {e}"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(tr("The file has no audio track", "O arquivo não tem nenhuma faixa de áudio"))?;
    let track_id = track.id;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| trf!("Unsupported codec: {e}", "Codec não suportado: {e}"))?;

    let mut samples = Vec::new();
    let mut second: Vec<f32> = Vec::new();
    // Reused across packets; rebuilt when a packet needs more frames or
    // a different channel layout than the current buffer was made for.
    let mut buffer: Option<(SampleBuffer<f32>, usize, usize)> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(trf!("Error reading the audio: {e}", "Erro ao ler o áudio: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // Corrupt frames are skipped rather than aborting the whole file.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(trf!("Error decoding the audio: {e}", "Erro ao decodificar o áudio: {e}")),
        };
        let spec = *decoded.spec();
        sample_rate = spec.rate;
        let channels = spec.channels.count().max(1);
        let frames = decoded.capacity();
        let (buf, _, _) = match &mut buffer {
            Some(b) if b.1 >= frames && b.2 == channels => b,
            _ => buffer.insert((SampleBuffer::new(frames as u64, spec), frames, channels)),
        };
        buf.copy_interleaved_ref(decoded);
        let frames = buf.samples().chunks(channels);
        match layout {
            Layout::Mono => {
                samples.extend(frames.map(|frame| frame.iter().sum::<f32>() / channels as f32))
            }
            Layout::Stereo => {
                for frame in frames {
                    samples.push(frame[0]);
                    if channels > 1 {
                        second.push(frame[1]);
                    }
                }
            }
        }
    }
    if samples.is_empty() || sample_rate == 0 {
        return Err(tr("No audio could be decoded", "Nenhum áudio decodificado").to_string());
    }
    let second = (second.len() == samples.len()).then_some(second);
    Ok((
        DecodedAudio {
            samples,
            sample_rate,
        },
        second,
    ))
}

/// Writes mono `samples` (-1..1) to `path` as 16-bit FLAC: lossless at
/// about half a WAV's size (isolated instrument tracks of transcribed tabs).
pub fn write_flac_mono(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let fail = |e: String| trf!("couldn't write {}: {e}", "não foi possível gravar {}: {e}", path.display());
    let ints: Vec<i32> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i32).collect();
    let config = flacenc::config::Encoder::default().into_verified().map_err(|e| fail(format!("{e:?}")))?;
    let source = flacenc::source::MemSource::from_samples(&ints, 1, 16, sample_rate as usize);
    let mut stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size).map_err(|e| fail(format!("{e:?}")))?;
    // flacenc counts the shorter last block in the minimum block size, so
    // readers (Symphonia) take the stream for a variable-block one and
    // reject its fixed-block frames. The FLAC spec leaves the last block out.
    stream
        .stream_info_mut()
        .set_block_sizes(config.block_size, config.block_size)
        .map_err(|e| fail(format!("{e:?}")))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| fail(format!("{e:?}")))?;
    std::fs::write(path, sink.as_slice()).map_err(|e| fail(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(rate: u32, channels: u16, frames: &[[i16; 2]]) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
            for frame in frames {
                for s in &frame[..channels as usize] {
                    writer.write_sample(*s).unwrap();
                }
            }
            writer.finalize().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn keeps_stereo_channels_apart() {
        let dir = std::env::temp_dir().join(format!("gva_stereo_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lr.wav");
        let frames: Vec<[i16; 2]> = (0..1000).map(|i| [i as i16, -(i as i16)]).collect();
        std::fs::write(&path, wav_bytes(44_100, 2, &frames)).unwrap();
        let stereo = decode_file_stereo(&path).unwrap();
        assert!(!stereo.mono_source);
        assert_eq!(stereo.left.len(), 1000);
        assert!(stereo.left[500] > 0.0 && stereo.right[500] < 0.0);
        assert!((stereo.left[500] + stereo.right[500]).abs() < 1e-6);
        let mono = dir.join("m.wav");
        std::fs::write(&mono, wav_bytes(44_100, 1, &frames)).unwrap();
        let both = decode_file_stereo(&mono).unwrap();
        assert!(both.mono_source && both.left == both.right);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_stereo_wav_to_mono() {
        let frames: Vec<[i16; 2]> = (0..1000).map(|_| [16384, 0]).collect();
        let audio = decode_bytes(wav_bytes(22_050, 2, &frames)).unwrap();
        assert_eq!(audio.sample_rate, 22_050);
        assert_eq!(audio.samples.len(), 1000);
        // Left at half scale, right silent: mono average is a quarter scale.
        assert!((audio.samples[10] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn sample_at_interpolates_and_is_silent_outside() {
        let audio = DecodedAudio { samples: vec![0.0, 1.0], sample_rate: 2 };
        assert_eq!(audio.sample_at(-1.0), 0.0);
        assert!((audio.sample_at(0.25) - 0.5).abs() < 1e-6);
        assert_eq!(audio.sample_at(5.0), 0.0);
    }
}
