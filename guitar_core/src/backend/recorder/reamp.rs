//! Stream a recorded DI through the same isolated 256-frame DSP as `render_at`.

use std::fs;
use std::path::{Path, PathBuf};

use super::takes::{DI, PendingTake, extension, file_error, is_pcm16};
use crate::backend::offline::{OfflineChain, RENDER_BLOCK};
use crate::shared::i18n::tr;
use crate::shared::pedals::PedalInstance;

/// Render a new standalone `<take>-reamp[-n].wav` at the input's own rate and
/// frame count. Returning false from `progress` cancels before publication,
/// including at 1.0. Input is native mono PCM16, never RMS-normalized.
pub fn reamp_take(
    dry: &Path,
    pedals: Vec<PedalInstance>,
    dir: &Path,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<Option<PathBuf>, String> {
    if !progress(0.0) { return Ok(None); }
    let parent = dry.parent().unwrap_or(Path::new("."));
    if !fs::symlink_metadata(dry).map_err(|e| file_error(dry, e))?.is_file() {
        return Err(tr("DI must be a regular WAV file", "A DI deve ser um arquivo WAV regular").into());
    }
    let named_after = if dry.file_name().is_some_and(|s| s == DI) && extension(parent, "gvatake") {
        if !fs::symlink_metadata(parent).map_err(|e| file_error(parent, e))?.is_dir() {
            return Err(tr("Not a take directory", "Não é uma pasta de gravação").into());
        }
        parent
    } else { dry };
    let stem = named_after.file_stem().ok_or_else(|| tr("Missing take name", "Nome da gravação ausente"))?;
    let mut reader = hound::WavReader::open(dry).map_err(|e| file_error(dry, e))?;
    let spec = reader.spec();
    if !is_pcm16(spec) {
        return Err(tr("DI must be a mono 16-bit PCM WAV", "A DI deve ser um WAV PCM mono de 16 bits").into());
    }
    let frames = reader.duration();
    super::check_wav_frames(u64::from(frames))?;
    // Live DSP bypasses a missing file. Don't publish a successful but wrong
    // re-amp if a file the player selected can't be loaded for this render.
    for pedal in pedals.iter().filter(|p| p.enabled) {
        use crate::shared::pedals::PedalDescription;
        match &pedal.description {
            PedalDescription::Nam(p) => {
                if let Some(path) = &p.model_path { crate::backend::pedals::nam::preload(path).map_err(|e| file_error(Path::new(path), e))?; }
            }
            PedalDescription::Cabinet(p) => {
                if let Some(path) = &p.ir_path {
                    let ir = hound::WavReader::open(path).map_err(|e| file_error(Path::new(path), e))?;
                    if ir.duration() == 0 { return Err(tr("The cabinet impulse response is empty", "A resposta ao impulso do gabinete está vazia").into()); }
                }
            }
            _ => {}
        }
    }
    let mut pending = PendingTake::reserve(dir, &format!("{}-reamp", stem.to_string_lossy()), false, true)?;
    let path = pending.playable();
    let mut writer = pending.writer(false, spec)?;
    let mut chain = OfflineChain::recorded(pedals);
    let mut input = reader.samples::<i16>();
    let mut block = [0i16; RENDER_BLOCK];
    let mut done = 0;
    while done < frames {
        let n = block.len().min((frames - done) as usize);
        for slot in &mut block[..n] {
            *slot = input.next().ok_or_else(|| tr("Unexpected end of DI", "Fim inesperado da DI"))?
                .map_err(|e| file_error(dry, e))?;
        }
        chain.render_block(&mut block[..n]);
        for &sample in &block[..n] { writer.write_sample(sample).map_err(|e| file_error(&path, e))?; }
        done += n as u32;
        if done < frames && !progress(done as f32 / frames as f32) { return Ok(None); }
    }
    writer.finalize().map_err(|e| file_error(&path, e))?;
    if !progress(1.0) { return Ok(None); }
    pending.publish().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::offline::{RenderLevel, render_at};
    use crate::backend::recorder::tests::{TestDir, pcm, write_pcm};
    use crate::shared::pedals::{DelayParams, PedalDescription};

    #[test]
    fn reamps_match_direct_recorded_level_across_blocks_at_native_rate() {
        let dir = TestDir::new();
        let pair = dir.0.join("quiet.gvatake");
        fs::create_dir(&pair).unwrap();
        let dry = pair.join(DI);
        let mut input: Vec<i16> = (0..789).map(|i| (i % 19) as i16 - 9).collect();
        input[255] = i16::MIN;
        input[256] = i16::MAX;
        write_pcm(&dry, 44_100, &input);
        write_pcm(&pair.join("processed.wav"), 44_100, &vec![22; input.len()]);
        let original = fs::read(&dry).unwrap();
        let original_processed = fs::read(pair.join("processed.wav")).unwrap();
        let bypass = reamp_take(&dry, Vec::new(), &dir.0, |_| true).unwrap().unwrap();
        assert_eq!(bypass, dir.0.join("quiet-reamp.wav"));
        assert_eq!(fs::read(&bypass).unwrap(), original); // even -32768 survives, no RMS scaling

        let pedals = vec![PedalInstance::new(PedalDescription::Delay(DelayParams {
            delay_ms: 2.0, taps: 2, feedback: 0.5, mix: 0.7, ..Default::default()
        }))];
        let floats: Vec<_> = input.iter().map(|&s| s as f32 / 32768.0).collect();
        let expected = render_at(pedals.clone(), &floats, RenderLevel::Recorded);
        assert_ne!(expected, floats);
        let mut reports = Vec::new();
        let rendered = reamp_take(&dry, pedals, &dir.0, |p| { reports.push(p); true }).unwrap().unwrap();
        assert_eq!(rendered, dir.0.join("quiet-reamp-2.wav"));
        assert_eq!(reports.first(), Some(&0.0));
        assert_eq!(reports.last(), Some(&1.0));
        assert!(reports.len() > 2 && reports.windows(2).all(|w| w[0] < w[1]));
        let (spec, samples) = pcm(&rendered);
        assert!(is_pcm16(spec));
        assert_eq!(spec.sample_rate, 44_100);
        assert_eq!(samples.len(), input.len());
        assert_eq!(samples.iter().map(|&s| s as f32 / 32768.0).collect::<Vec<_>>(), expected);
        assert_eq!(fs::read(&dry).unwrap(), original);
        assert_eq!(fs::read(pair.join("processed.wav")).unwrap(), original_processed);
    }

    #[test]
    fn reamp_never_consumes_or_changes_a_prepared_live_looper_session() {
        use crate::shared::pedals::{LooperCommand, LooperParams};
        let dir = TestDir::new();
        let dry = dir.0.join("live.wav");
        let input = [i16::MIN, -6, 80, i16::MAX, 7];
        write_pcm(&dry, 32_000, &input);
        let mut looper = LooperParams { max_loop_seconds: 0.25, ..Default::default() };
        looper.prepare_live(16, 120.0, 4).unwrap();
        looper.set_transport(LooperCommand::Record);
        let live = looper.session.clone().unwrap();
        {
            // Seal four real frames, then release the live renderer. A wrong
            // attachment during reamp could now actually read or edit this loop.
            use crate::backend::capture::{AudioSetup, OfflineOutput};
            let (tx, _rx) = crossbeam::channel::bounded(8);
            let setup = AudioSetup::without_audio(tx);
            let mut output = OfflineOutput::new(&setup, vec![PedalInstance::new(PedalDescription::Looper(looper.clone()))]);
            for s in [100, 200, 300, 400] { setup.input_tx.send(s).unwrap(); }
            output.render(4);
        }
        let before = live.status();
        assert_eq!((before.command, before.layers, before.length_samples), (LooperCommand::Play, 1, 4));
        looper.set_transport(LooperCommand::Overdub);
        let pedals = vec![PedalInstance::new(PedalDescription::Looper(looper))];
        let rendered = reamp_take(&dry, pedals, &dir.0, |_| true).unwrap().unwrap();
        assert_eq!(pcm(&rendered).1, input);
        assert_eq!(live.status(), before);
    }

    #[test]
    fn reamp_reports_missing_enabled_cabinet_instead_of_saving_a_dry_copy() {
        use crate::shared::pedals::CabinetParams;
        let dir = TestDir::new();
        let dry = dir.0.join("DI.wav");
        write_pcm(&dry, 48_000, &[10; 500]);
        let missing = dir.0.join("missing.wav").display().to_string();
        let mut pedal = PedalInstance::new(PedalDescription::Cabinet(CabinetParams { ir_path: Some(missing.clone()), ..Default::default() }));
        let error = reamp_take(&dry, vec![pedal.clone()], &dir.0, |_| true).unwrap_err();
        assert!(error.contains(&missing));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        pedal.enabled = false;
        assert!(reamp_take(&dry, vec![pedal], &dir.0, |_| true).unwrap().is_some());
    }

    #[test]
    fn cancel_and_input_or_publish_errors_leave_no_partial_exports() {
        let dir = TestDir::new();
        let dry = dir.0.join("riff.wav");
        write_pcm(&dry, 32_000, &[37; 777]);
        let original = fs::read(&dry).unwrap();
        for threshold in [0.0, 0.25, 1.0] {
            let result = reamp_take(&dry, Vec::new(), &dir.0, |p| p < threshold);
            assert_eq!(result.unwrap(), None);
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
            assert_eq!(fs::read(&dry).unwrap(), original);
        }
        let late = dir.0.join("riff-reamp.wav");
        assert!(reamp_take(&dry, Vec::new(), &dir.0, |p| {
            if p == 1.0 { fs::write(&late, b"keep me").unwrap(); }
            true
        }).is_err());
        assert_eq!(fs::read(&late).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
        // Valid header, truncated PCM partway through a later block.
        fs::OpenOptions::new().write(true).open(&dry).unwrap().set_len(600).unwrap();
        assert!(reamp_take(&dry, Vec::new(), &dir.0, |_| true).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
        let stereo = dir.0.join("stereo.wav");
        let spec = hound::WavSpec { channels: 2, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        hound::WavWriter::create(&stereo, spec).unwrap().finalize().unwrap();
        assert!(reamp_take(&stereo, Vec::new(), &dir.0, |_| true).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    }
}
