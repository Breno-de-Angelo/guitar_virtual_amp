//! Frame-aligned mono PCM16 recording. The callback only pushes a Copy frame
//! onto a bounded lock-free queue. All file I/O stays off the audio thread;
//! the worker publishes only after the entire take has finalized.

mod reamp;
mod takes;
pub use reamp::reamp_take;
pub use takes::{Recording, delete_take, list_recordings, rename_take};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam::queue::ArrayQueue;

use crate::backend::controls::{AudioControls, RecordSource};
use crate::shared::i18n::tr;
use crate::shared::paths;
use crate::trf;
use takes::{PendingTake, file_error};

/// Two seconds of frames at 48 kHz.
pub const RECORD_CHANNEL_SAMPLES: usize = 96_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordFrame {
    /// Post-input-gain, pre-chain signed PCM.
    pub dry: i16,
    /// Post-chain guitar in Guitar mode; the pre-master mix in Mix mode.
    pub processed: i16,
}

const _: () = assert!(std::mem::size_of::<RecordFrame>() == 4);

pub type RecordQueue = Arc<ArrayQueue<RecordFrame>>;

pub fn record_channel() -> (RecordQueue, RecordQueue) {
    let queue = Arc::new(ArrayQueue::new(RECORD_CHANNEL_SAMPLES));
    (queue.clone(), queue)
}

/// `<data dir>/guitar_virtual_amp/recordings`.
pub fn recordings_dir() -> Option<PathBuf> {
    paths::app_data_dir().map(|d| d.join("recordings"))
}

/// Name for a recording started now, e.g. `take-20261125-231502`.
fn name_for_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("take-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// Write one sealed pass in the same library as the recorder. Stage the WAV
/// so that a scan never exposes a half-written file, even on cancellation/error.
/// Worker thread only; `PendingTake` numbers collisions without clobbering files.
pub fn export_loop(session: &crate::shared::pedals::LooperSession, bits: u16, dir: &Path) -> Result<PathBuf, String> {
    let name = name_for_now().replacen("take-", "loop-", 1);
    let mut pending = PendingTake::reserve(dir, &name, false, true)?;
    pending.write_loop(session, bits)?;
    pending.publish()
}

/// UTC calendar date and time for a Unix timestamp (Howard Hinnant's
/// days-from-civil algorithm, inverted), to avoid a date-time dependency.
fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

/// RIFF has 32-bit sizes: leave room for the header rather than wrapping an
/// apparently valid, truncated WAV (two bytes per mono frame).
fn check_wav_frames(frames: u64) -> Result<(), String> {
    if frames > (u32::MAX as u64 - 36) / 2 {
        Err(tr("Recording exceeds the WAV size limit", "A gravação excede o limite de tamanho do WAV").into())
    } else { Ok(()) }
}

/// Field order matters on early exits: close WAV handles before unlinking
/// staged files (also when spawning the worker fails).
struct RecordingFiles {
    processed: takes::Writer,
    di: Option<takes::Writer>,
    pending: PendingTake,
}

impl RecordingFiles {
    fn write(&mut self, frame: RecordFrame) -> hound::Result<()> {
        self.processed.write_sample(frame.processed)?;
        if let Some(di) = &mut self.di { di.write_sample(frame.dry)?; }
        Ok(())
    }

    fn finish(self, path: &Path) -> Result<PathBuf, String> {
        if let Some(di) = self.di { di.finalize().map_err(|e| file_error(path, e))?; }
        self.processed.finalize().map_err(|e| file_error(path, e))?;
        self.pending.publish()
    }
}

/// A second handle to the same queue must not drain it while a previous
/// worker is arming or closing. Release even if opening/spawning failed.
struct QueueLease(Arc<AudioControls>);

impl Drop for QueueLease {
    fn drop(&mut self) { self.0.set_record_source(None); }
}

struct ActiveRecording {
    _lease: QueueLease,
    path: PathBuf,
    started: Instant,
    source: RecordSource,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<Result<PathBuf, String>>,
}

/// UI-side handle: starts and stops recordings.
pub struct Recorder {
    rx: RecordQueue,
    controls: Arc<AudioControls>,
    active: Option<ActiveRecording>,
}

impl Recorder {
    pub fn new(rx: RecordQueue, controls: Arc<AudioControls>) -> Self {
        Self { rx, controls, active: None }
    }

    pub fn is_recording(&self) -> bool { self.active.is_some() }

    pub fn overflowed(&self) -> bool { self.active.is_some() && self.controls.record_overflowed() }

    /// Stop and report a disk error or an overrun immediately, not when the
    /// player finally clicks Stop after a long take.
    pub fn needs_stop(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.worker.is_finished() || self.controls.record_overflowed())
    }

    pub fn elapsed_secs(&self) -> Option<f64> {
        self.active.as_ref().map(|a| a.started.elapsed().as_secs_f64())
    }

    pub fn source(&self) -> Option<RecordSource> { self.active.as_ref().map(|a| a.source) }

    pub fn current_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|a| a.path.as_path())
    }

    /// Returns the future playable path (`processed.wav` or a root WAV).
    /// No incomplete recording is exposed at that path.
    pub fn start(&mut self, dir: &Path, source: RecordSource, sample_rate: u32) -> Result<PathBuf, String> {
        if self.active.is_some() || !self.controls.claim_record_queue() {
            return Err(tr("Already recording", "Já está gravando").into());
        }
        let lease = QueueLease(self.controls.clone());
        let spec = hound::WavSpec { channels: 1, sample_rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        if !takes::is_pcm16(spec) {
            return Err(tr("Invalid recording sample rate", "Taxa de amostragem de gravação inválida").into());
        }
        let paired = source == RecordSource::Guitar;
        let mut pending = PendingTake::reserve(dir, &name_for_now(), paired, true)?;
        let path = pending.playable();
        let processed = pending.writer(false, spec)?;
        let di = if paired { Some(pending.writer(true, spec)?) } else { None };
        let mut files = RecordingFiles { processed, di, pending };
        while self.rx.pop().is_some() {} // e.g. a previous worker failed before draining
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let rx = self.rx.clone();
        let controls = self.controls.clone();
        let worker_path = path.clone();
        let worker = std::thread::Builder::new().name("wav-recorder".into()).spawn(move || {
            let mut frames = 0u64;
            loop {
                // Observe the close *before* the final drain: no admitted
                // callback can still be about to enqueue its last frame.
                let closing = worker_stop.load(Ordering::Acquire);
                while let Some(frame) = rx.pop() {
                    frames += 1;
                    check_wav_frames(frames)?;
                    files.write(frame).map_err(|e| file_error(&worker_path, e))?;
                }
                if closing { break; }
                std::thread::sleep(Duration::from_millis(4));
            }
            if frames == 0 && controls.record_overflowed() {
                return Err(tr("Recording buffer filled before any frames were saved", "O buffer de gravação encheu antes de salvar o primeiro quadro").into());
            }
            files.finish(&worker_path)
        }).map_err(|e| trf!("Can't start recording: {e}", "Não foi possível iniciar a gravação: {e}"))?;
        self.controls.set_record_source(Some(source));
        self.active = Some(ActiveRecording { _lease: lease, path: path.clone(), started: Instant::now(), source, stop, worker });
        Ok(path)
    }

    /// The worker ended on its own (a disk error) or the queue overflowed: the
    /// UI stops the take and reports it right away.
    pub(crate) fn worker_finished(&self) -> bool { self.needs_stop() }

    /// The audio device failed or disappeared mid-take. Keep what was recorded
    /// (finalized and listed like any take) and tell the user it was cut short.
    /// `None` if nothing was recording.
    pub(crate) fn interrupt_device(&mut self) -> Option<Result<PathBuf, String>> {
        let result = self.stop()?;
        Some(Err(match result {
            Ok(path) => trf!(
                "Recording stopped: the audio device failed. What was recorded is saved in {}",
                "A gravação parou: o dispositivo de áudio falhou. O que foi gravado está em {}",
                path.display()
            ),
            Err(e) => trf!(
                "Recording stopped: the audio device failed, and the take could not be saved: {e}",
                "A gravação parou: o dispositivo de áudio falhou e o take não pôde ser salvo: {e}"
            ),
        }))
    }

    pub fn stop(&mut self) -> Option<Result<PathBuf, String>> {
        let active = self.active.take()?;
        self.controls.close_record_queue();
        // Only the non-realtime side waits, even on I/O/overflow failures.
        // Do not let a producer from the previous take outlive its consumer.
        while !self.controls.record_callbacks_done() { std::thread::sleep(Duration::from_millis(1)); }
        active.stop.store(true, Ordering::Release);
        Some(active.worker.join().unwrap_or_else(|_| Err(tr("The recording thread crashed", "A thread de gravação travou").into())))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) { let _ = self.stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicU32;

    /// Exclusively created: no deleting/reusing somebody else's temp directory.
    pub(super) struct TestDir(pub PathBuf);
    impl TestDir {
        pub fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            loop {
                let path = std::env::temp_dir().join(format!("gva-take-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(std::fs::canonicalize(path).unwrap()),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("test directory: {e}"),
                }
            }
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    pub(super) fn pcm(path: &Path) -> (hound::WavSpec, Vec<i16>) {
        let mut reader = hound::WavReader::open(path).unwrap();
        (reader.spec(), reader.samples::<i16>().collect::<Result<_, _>>().unwrap())
    }

    pub(super) fn write_pcm(path: &Path, rate: u32, samples: &[i16]) {
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples { writer.write_sample(s).unwrap(); }
        writer.finalize().unwrap();
    }

    #[test]
    fn converts_unix_time_to_a_calendar_date() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_unix(1_709_210_096), (2024, 2, 29, 12, 34, 56));
    }

    #[test]
    fn offline_output_records_exact_gained_and_processed_pcm_with_wet_analysis() {
        use crate::backend::audio_file::DecodedAudio;
        use crate::backend::capture::{AudioSetup, OfflineOutput};
        use crate::backend::offline::RENDER_RATE;
        use crate::backend::pedals::pedal::PedalChain;
        use crate::shared::pedals::{LowPassParams, PedalDescription, PedalInstance};

        let dir = TestDir::new();
        let (analysis_tx, analysis_rx) = crossbeam::channel::bounded(32);
        let setup = AudioSetup::without_audio(analysis_tx);
        let mut output = OfflineOutput::new(&setup, Vec::new());
        let mut recorder = Recorder::new(setup.record_rx.clone(), setup.controls.clone());
        setup.controls.set_analysis_dry(false);
        setup.controls.set_input_gain(2.0);
        setup.controls.set_muted(true);
        setup.metronome_running.store(true, Ordering::Relaxed);
        setup.song_player.start_preview(Arc::new(DecodedAudio { samples: vec![0.5; 64], sample_rate: RENDER_RATE }), 0.0);
        let path = recorder.start(&dir.0, RecordSource::Guitar, RENDER_RATE).unwrap();
        let raw = [i16::MIN, i16::MAX, -1, 0, 1000, 20_000, -20_000];
        let gained = [i16::MIN, i16::MAX, -2, 0, 2000, i16::MAX, i16::MIN];
        for s in raw { setup.input_tx.send(s).unwrap(); }
        assert_eq!(output.render(raw.len()), [0.0; 7]); // master mute affects neither stem
        let pedals = vec![PedalInstance::new(PedalDescription::LowPass(LowPassParams { frequency: 1000.0 }))];
        let mut effected = gained;
        PedalChain::from_description(pedals.clone()).process_block(&mut effected);
        assert_ne!(effected, gained);
        setup.pedal_tx.send(pedals).unwrap();
        for s in raw { setup.input_tx.send(s).unwrap(); }
        assert_eq!(output.render(raw.len()), [0.0; 7]);
        assert!(setup.controls.metronome_position().1 > 0);
        assert!(list_recordings(&dir.0).is_empty());
        assert_eq!(recorder.stop().unwrap().unwrap(), path);

        let dry = [gained, gained].concat();
        let wet = [gained, effected].concat();
        assert_eq!(analysis_rx.try_iter().collect::<Vec<_>>(), wet);
        let listed = list_recordings(&dir.0);
        let [take] = &listed[..] else { panic!("expected one take") };
        assert_eq!(take.path, dir.0.join(format!("{}.gvatake/processed.wav", take.name())));
        assert_eq!(take.path, path);
        assert_eq!(take.duration_secs, dry.len() as f64 / RENDER_RATE as f64);
        let dry_path = take.dry_path.as_ref().unwrap();
        assert_eq!(dry_path, &path.with_file_name("di.wav"));
        for (stem, expected) in [(dry_path, dry), (&path, wet)] {
            let (spec, actual) = pcm(stem);
            assert!(takes::is_pcm16(spec));
            assert_eq!(spec.sample_rate, RENDER_RATE);
            assert_eq!(actual, expected);
            let bytes: Vec<_> = expected.iter().flat_map(|s| s.to_le_bytes()).collect();
            assert!(fs::read(stem).unwrap().ends_with(&bytes));
        }
    }

    #[test]
    fn offline_mix_is_one_pre_master_wav_alongside_legacy_wavs() {
        use crate::backend::audio_file::DecodedAudio;
        use crate::backend::capture::{AudioSetup, OfflineOutput};
        use crate::backend::offline::RENDER_RATE;

        let dir = TestDir::new();
        let legacy = dir.0.join("old.WAV");
        write_pcm(&legacy, 8000, &[42]);
        let (tx, _rx) = crossbeam::channel::bounded(16);
        let setup = AudioSetup::without_audio(tx);
        let mut output = OfflineOutput::new(&setup, Vec::new());
        let mut recorder = Recorder::new(setup.record_rx.clone(), setup.controls.clone());
        setup.controls.set_output_volume(0.25);
        setup.metronome_running.store(true, Ordering::Relaxed);
        setup.song_player.start_preview(Arc::new(DecodedAudio { samples: vec![0.25; 16], sample_rate: RENDER_RATE }), 0.0);
        let path = recorder.start(&dir.0, RecordSource::Mix, RENDER_RATE).unwrap();
        setup.input_tx.send(i16::MAX).unwrap();
        let speakers = output.render(4);
        let mixed: Vec<_> = speakers.iter().map(|s| (s * 4.0 * i16::MAX as f32) as i16).collect();
        assert_eq!(mixed[0], i16::MAX); // guitar + song clipped
        assert!(mixed[1] > 8192); // song plus metronome, no guitar
        assert_eq!(recorder.stop().unwrap().unwrap(), path);
        assert_eq!(path.parent(), Some(dir.0.as_path()));
        assert_eq!(pcm(&path).1, mixed);
        let listed = list_recordings(&dir.0);
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|r| r.dry_path.is_none()));
        assert!(listed.iter().any(|r| r.name() == "old" && r.path == legacy));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn overflow_rejects_empty_take_and_next_recording_recovers() {
        use crate::backend::capture::{AudioSetup, OfflineOutput};
        let dir = TestDir::new();
        let (tx, _rx) = crossbeam::channel::bounded(16);
        let mut setup = AudioSetup::without_audio(tx);
        let mut recorder = Recorder::new(setup.record_rx.clone(), setup.controls.clone());
        // A full, undrained callback sink simulates a stalled disk worker
        // deterministically, without relying on audio/disk thread scheduling.
        setup.record_tx = Arc::new(ArrayQueue::new(1));
        let mut output = OfflineOutput::new(&setup, Vec::new());
        let path = recorder.start(&dir.0, RecordSource::Guitar, 48000).unwrap();
        output.render(2);
        assert!(setup.controls.record_overflowed());
        assert!(recorder.stop().unwrap().is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        setup.record_tx = setup.record_rx.clone();
        let mut output = OfflineOutput::new(&setup, Vec::new());
        let path = recorder.start(&dir.0, RecordSource::Mix, 48000).unwrap();
        output.render(2);
        assert_eq!(recorder.stop().unwrap().unwrap(), path);
        assert_eq!(pcm(&path).1, [0, 0]);
    }

    #[test]
    fn overflow_keeps_the_aligned_prefix_and_never_splices_later_frames() {
        let dir = TestDir::new();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, controls.clone());
        let path = recorder.start(&dir.0, RecordSource::Guitar, 48_000).unwrap();
        tx.push(RecordFrame { dry: -99, processed: 33 }).unwrap();
        controls.record_block().unwrap().mark_overflow();
        assert!(recorder.needs_stop());
        assert!(controls.record_block().is_none(), "no subsequent callback can record across the gap");
        assert_eq!(recorder.stop().unwrap().unwrap(), path);
        assert_eq!(pcm(&path).1, [33]);
        assert_eq!(pcm(&path.with_file_name("di.wav")).1, [-99]);
    }

    #[test]
    fn late_publication_collision_never_replaces_other_files() {
        let dir = TestDir::new();
        let controls = Arc::new(AudioControls::default());
        let (_tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, controls);
        for source in [RecordSource::Guitar, RecordSource::Mix] {
            let path = recorder.start(&dir.0, source, 8000).unwrap();
            if source == RecordSource::Guitar { fs::create_dir(path.parent().unwrap()).unwrap(); }
            fs::write(&path, b"unrelated").unwrap();
            assert!(recorder.stop().unwrap().is_err());
            assert_eq!(fs::read(&path).unwrap(), b"unrelated");
        }
        assert!(list_recordings(&dir.0).is_empty());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
        assert!(recorder.start(&dir.0, RecordSource::Mix, 0).is_err());
        assert!(recorder.start(&dir.0, RecordSource::Mix, u32::MAX).is_err());
        assert!(check_wav_frames((u32::MAX as u64 - 36) / 2).is_ok());
        assert!(check_wav_frames((u32::MAX as u64 - 36) / 2 + 1).is_err());
    }

    #[test]
    fn stop_includes_admitted_frames_and_restart_discards_stale_frames() {
        let dir = TestDir::new();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, controls.clone());
        let stale = RecordFrame { dry: 123, processed: -321 };
        tx.push(stale).unwrap();
        let path = recorder.start(&dir.0, RecordSource::Guitar, 8000).unwrap();
        assert!(list_recordings(&dir.0).is_empty());
        let block = controls.record_block().unwrap();
        std::thread::scope(|scope| {
            let stop = scope.spawn(|| recorder.stop().unwrap());
            while controls.record_source().is_some() { std::thread::yield_now(); }
            assert!(controls.record_block().is_none());
            let mut competing = Recorder::new(tx.clone(), controls.clone());
            assert!(competing.start(&dir.0, RecordSource::Guitar, 8000).is_err());
            tx.push(RecordFrame { dry: i16::MIN, processed: i16::MAX }).unwrap();
            drop(block);
            assert_eq!(stop.join().unwrap().unwrap(), path);
        });
        assert_eq!(pcm(&path).1, [i16::MAX]);
        assert_eq!(pcm(&path.with_file_name("di.wav")).1, [i16::MIN]);
        tx.push(stale).unwrap();
        let next = recorder.start(&dir.0, RecordSource::Guitar, 8000).unwrap();
        assert_ne!(next, path);
        tx.push(RecordFrame { dry: i16::MAX, processed: i16::MIN }).unwrap();
        assert_eq!(recorder.stop().unwrap().unwrap(), next);
        assert_eq!(pcm(&next).1, [i16::MIN]);
        assert_eq!(pcm(&next.with_file_name("di.wav")).1, [i16::MAX]);
    }
}
