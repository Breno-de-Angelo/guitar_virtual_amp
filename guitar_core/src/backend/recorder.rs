//! Records what the output callback produces into 16-bit mono WAV files.
//!
//! The tap never waits for the writer. A finished take becomes visible only
//! after WAV finalization; if the tap lost samples, stop reports the loss and
//! keeps the available audio separately instead of publishing a complete take.

use std::fs;
use std::io::{self, BufWriter, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam::channel::{bounded, Receiver, RecvTimeoutError, Sender, TryRecvError};
use tempfile::NamedTempFile;

use crate::backend::controls::{AudioControls, RecordSource};
use crate::shared::i18n::{Language, language, tr};
use crate::shared::paths;
use crate::trf;

/// Two seconds at 48 kHz: the worker only has to wake up a few times per
/// second to keep up.
pub const RECORD_CHANNEL_SAMPLES: usize = 96_000;

/// Creates the channel the output callback writes recorded samples into.
pub fn record_channel() -> (Sender<f32>, Receiver<f32>) {
    bounded(RECORD_CHANNEL_SAMPLES)
}

/// One admitted output block. Registration and the second mode check are
/// ordered with stop: either stop waits for this block (including its drop
/// count), or the block never gets permission to send to the old take.
pub(super) struct RecordTap<'a> {
    controls: &'a AudioControls,
    tx: &'a Sender<f32>,
    pub(super) source: RecordSource,
    dropped: u64,
}

impl<'a> RecordTap<'a> {
    pub(super) fn begin(controls: &'a AudioControls, tx: &'a Sender<f32>) -> Option<Self> {
        let source = controls.record_source()?; // Idle: just one load, no registration.
        controls.record_blocks.fetch_add(1, Ordering::SeqCst);
        let mut tap = Self { controls, tx, source, dropped: 0 };
        tap.source = controls.record_source()?; // `?` also drops the registration.
        Some(tap)
    }

    pub(super) fn send(&mut self, sample: f32) {
        if self.tx.try_send(sample).is_err() {
            self.dropped += 1;
        }
    }
}

impl Drop for RecordTap<'_> {
    fn drop(&mut self) {
        if self.dropped != 0 {
            self.controls.record_dropped.fetch_add(self.dropped, Ordering::Relaxed);
        }
        self.controls.record_blocks.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `<data dir>/guitar_virtual_amp/recordings`.
pub fn recordings_dir() -> Option<PathBuf> {
    paths::app_data_dir().map(|d| d.join("recordings"))
}

/// A finished recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub duration_secs: f64,
}

/// WAV files in `dir`, newest first.
pub fn list_recordings(dir: &Path) -> Vec<Recording> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<(std::time::SystemTime, Recording)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .filter_map(|path| {
            let reader = hound::WavReader::open(&path).ok()?;
            let spec = reader.spec();
            let frames = reader.duration();
            // A legacy/truncated WAV can still have a readable length in its
            // header. Check the payload without decoding the whole recording.
            let pcm_bytes = u64::from(reader.len()) * u64::from(spec.bits_per_sample.div_ceil(8));
            let mut input = reader.into_inner();
            let data_start = input.stream_position().ok()?;
            let metadata = input.get_ref().metadata().ok()?;
            if frames == 0 || spec.sample_rate == 0 || metadata.len().checked_sub(data_start)? < pcm_bytes {
                return None;
            }
            let duration_secs = f64::from(frames) / f64::from(spec.sample_rate);
            Some((metadata.modified().ok()?, Recording { path, duration_secs }))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, r)| r).collect()
}

/// File stem for a recording started now, e.g. `take-20261125-231502`.
fn take_stem_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("take-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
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

fn numbered_stems(stem: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(stem.to_owned()).chain((2u64..).map(move |n| format!("{stem}-{n}")))
}

/// Exclusively create a sibling `.part`, never open an existing take for
/// writing. A stale part (including one from a crashed process) is not ours.
fn reserve_take(dir: &Path, stem: &str) -> io::Result<(PathBuf, NamedTempFile)> {
    for name in numbered_stems(stem) {
        let path = dir.join(format!("{name}.wav"));
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        match tempfile::Builder::new().prefix(&name).rand_bytes(0).suffix(".part").tempfile_in(dir) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("exhausted take numbers")
}

/// Even after reservation, another program may have created the destination.
/// Never replace it, and never fall back to copying into a visible WAV.
fn publish_take(mut stage: NamedTempFile, path: &Path, incomplete: bool) -> Result<PathBuf, String> {
    let stem = path.file_stem().and_then(|s| s.to_str()).expect("generated take name");
    let ext = if incomplete { "wav.partial" } else { "wav" };
    for name in numbered_stems(stem) {
        let dest = path.with_file_name(format!("{name}.{ext}"));
        match stage.persist_noclobber(&dest) {
            Ok(_) => return Ok(dest),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => stage = e.file,
            Err(e) => {
                let error = e.error;
                let reason = trf!("Can't save {}: {error}", "Não foi possível salvar {}: {error}", dest.display());
                return Err(keep_part(e.file, reason));
            }
        }
    }
    unreachable!("exhausted take numbers")
}

/// Don't discard potentially recoverable bytes on an I/O error or panic.
/// Unlike a `.wav.partial`, a `.part` may not have a usable WAV header.
fn keep_part(stage: NamedTempFile, reason: String) -> String {
    match stage.keep() {
        Ok((_, path)) => trf!(
            "{reason}. Unpublished file (may be incomplete): {}",
            "{reason}. Arquivo não publicado (pode estar incompleto): {}", path.display()
        ),
        Err(e) => trf!(
            "{reason}. Couldn't keep the temporary file: {}",
            "{reason}. Não foi possível preservar o arquivo temporário: {}", e.error
        ),
    }
}

// Classic mono PCM16: the RIFF chunk length is 36 + 2 * frames, a u32.
const WAV_FRAME_LIMIT: u64 = (u32::MAX as u64 - 36) / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End { Stopped, DeviceFailed, Disconnected, Stalled, SizeLimit }

struct Written {
    frames: u64,
    end: End,
}

fn write_take<W: Write + Seek>(
    mut writer: hound::WavWriter<W>, rx: Receiver<f32>, stop: &AtomicBool, frame_limit: u64,
) -> Result<Written, String> {
    let mut frames = 0;
    let mut idle_since = None;
    let end = loop {
        // Once stop closes the tap, drain *all* admitted frames. Unlike
        // try_iter(), try_recv() distinguishes a clean drain from a lost input.
        let sample = if stop.load(Ordering::Acquire) {
            match rx.try_recv() {
                Ok(sample) => sample,
                Err(TryRecvError::Empty) => break End::Stopped,
                Err(TryRecvError::Disconnected) => break End::Disconnected,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(sample) => {
                    idle_since = None;
                    sample
                }
                Err(RecvTimeoutError::Timeout) => {
                    // DeviceManager keeps the sender for retries. If callbacks stop
                    // after a disconnect, the channel stays connected but no frames
                    // arrive (even a silent functioning device sends zero samples).
                    if idle_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2)
                        && !stop.load(Ordering::Acquire)
                    {
                        break End::Stalled;
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break End::Disconnected,
            }
        };
        if frames == frame_limit {
            break End::SizeLimit; // Don't let Hound overflow its RIFF size fields.
        }
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        writer.write_sample(value).map_err(|e| trf!("Can't write recording: {e}", "Não foi possível escrever a gravação: {e}"))?;
        frames += 1;
    };
    writer.finalize().map_err(|e| trf!("Can't finalize WAV: {e}", "Não foi possível finalizar o WAV: {e}"))?;
    Ok(Written { frames, end })
}

fn incomplete_reason(lang: Language, end: End, dropped: u64) -> String {
    let (reason, lost) = match lang {
        Language::English => (
            match end {
                End::DeviceFailed => "Recording interrupted by an audio device failure.",
                End::Disconnected => "Recording input disconnected.",
                End::Stalled => "Audio stopped reaching the recorder. Check the output device.",
                End::SizeLimit => "WAV size limit reached.",
                End::Stopped => "Incomplete take.",
            },
            "Dropped samples",
        ),
        Language::Portuguese => (
            match end {
                End::DeviceFailed => "Gravação interrompida por falha no dispositivo de áudio.",
                End::Disconnected => "A entrada da gravação foi desconectada.",
                End::Stalled => "O áudio parou de chegar ao gravador. Confira o dispositivo de saída.",
                End::SizeLimit => "A gravação atingiu o limite de tamanho do WAV.",
                End::Stopped => "Gravação incompleta.",
            },
            "Amostras perdidas",
        ),
    };
    if dropped == 0 { reason.to_owned() } else { format!("{reason} {lost}: {dropped}.") }
}

fn incomplete_message(lang: Language, end: End, dropped: u64, recovered: Option<&Path>) -> String {
    let msg = incomplete_reason(lang, end, dropped);
    let (kept, empty) = match lang {
        Language::English => ("Available audio", "No audio was saved."),
        Language::Portuguese => ("Áudio disponível", "Nenhum áudio foi salvo."),
    };
    match recovered {
        Some(path) => format!("{msg} {kept}: {}", path.display()),
        None => format!("{msg} {empty}"),
    }
}

struct ActiveRecording {
    path: PathBuf,
    stage: NamedTempFile,
    started: Instant,
    source: RecordSource,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<Result<Written, String>>,
}

impl ActiveRecording {
    fn finish(self, requested: End, dropped: u64) -> Result<PathBuf, String> {
        let force_partial = requested != End::Stopped || dropped != 0;
        let detail = match self.finalize(force_partial) {
            Ok((End::Stopped, Some(path))) if !force_partial => return Ok(path),
            Ok((end, path)) if end == End::Stopped || requested == End::Stopped => {
                let reason = if end == End::Stopped { requested } else { end };
                return Err(incomplete_message(language(), reason, dropped, path.as_deref()));
            }
            Ok((end, path)) => incomplete_message(language(), end, 0, path.as_deref()),
            Err(error) => error,
        };
        // A device failure or overrun must not hide an independent writer error (or vice versa).
        Err(if force_partial { format!("{} {detail}", incomplete_reason(language(), requested, dropped)) } else { detail })
    }

    fn finalize(self, force_partial: bool) -> Result<(End, Option<PathBuf>), String> {
        self.stop.store(true, Ordering::Release);
        let written = match self.worker.join() {
            Ok(Ok(written)) => written,
            Ok(Err(e)) => return Err(keep_part(self.stage, e)),
            Err(_) => return Err(keep_part(self.stage, tr("The recording thread crashed", "A thread de gravação travou").into())),
        };
        if written.frames == 0 {
            return Ok((written.end, None));
        }
        if let Err(e) = self.stage.as_file().sync_all() {
            return Err(keep_part(self.stage, trf!("Can't finish saving recording: {e}", "Não foi possível concluir a gravação: {e}")));
        }
        let path = publish_take(self.stage, &self.path, force_partial || written.end != End::Stopped)?;
        Ok((written.end, Some(path)))
    }
}

/// UI-side handle: starts and stops recordings.
pub struct Recorder {
    rx: Receiver<f32>,
    controls: Arc<AudioControls>,
    active: Option<ActiveRecording>,
}

impl Recorder {
    pub fn new(rx: Receiver<f32>, controls: Arc<AudioControls>) -> Self {
        Self { rx, controls, active: None }
    }

    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    /// An input disconnect, writer error or panic can end the worker before Stop.
    pub(crate) fn worker_finished(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.worker.is_finished())
    }

    /// Seconds since the current recording started.
    pub fn elapsed_secs(&self) -> Option<f64> {
        self.active.as_ref().map(|a| a.started.elapsed().as_secs_f64())
    }

    pub fn source(&self) -> Option<RecordSource> {
        self.active.as_ref().map(|a| a.source)
    }

    /// Intended WAV path. Stop returns the actual name after no-clobber publication.
    pub fn current_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|a| a.path.as_path())
    }

    /// Starts recording `source` in `dir` and returns the intended WAV path.
    pub fn start(&mut self, dir: &Path, source: RecordSource, sample_rate: u32) -> Result<PathBuf, String> {
        self.start_with_sink(dir, source, sample_rate, BufWriter::new)
    }

    fn start_with_sink<W: Write + Seek + Send + 'static>(
        &mut self, dir: &Path, source: RecordSource, sample_rate: u32, sink: impl FnOnce(fs::File) -> W,
    ) -> Result<PathBuf, String> {
        if self.active.is_some() {
            return Err(tr("Already recording", "Já está gravando").into());
        }
        // PCM16 mono needs a nonzero rate and a representable byte rate (rate * 2).
        if sample_rate == 0 || sample_rate.checked_mul(2).is_none() {
            return Err(trf!("Invalid WAV sample rate: {sample_rate}", "Taxa de amostragem inválida para WAV: {sample_rate}"));
        }
        fs::create_dir_all(dir).map_err(|e| trf!("Can't create {}: {e}", "Não foi possível criar {}: {e}", dir.display()))?;
        let (path, stage) = reserve_take(dir, &take_stem_now())
            .map_err(|e| trf!("Can't create recording in {}: {e}", "Não foi possível criar a gravação em {}: {e}", dir.display()))?;
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let file = stage.as_file().try_clone().map_err(|e| trf!("Can't open recording: {e}", "Não foi possível abrir a gravação: {e}"))?;
        let writer = hound::WavWriter::new(sink(file), spec)
            .map_err(|e| trf!("Can't start WAV: {e}", "Não foi possível iniciar o WAV: {e}"))?;
        // Samples left over from an earlier failed worker.
        while self.rx.try_recv().is_ok() {}
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let rx = self.rx.clone();
        let worker = std::thread::Builder::new().spawn(move || write_take(writer, rx, &worker_stop, WAV_FRAME_LIMIT))
            .map_err(|e| trf!("Can't start recording thread: {e}", "Não foi possível iniciar a thread de gravação: {e}"))?;
        self.controls.set_record_source(Some(source));
        self.active = Some(ActiveRecording { path: path.clone(), stage, started: Instant::now(), source, stop, worker });
        Ok(path)
    }

    /// Stops the current recording. Only a complete, published take is `Ok`.
    pub fn stop(&mut self) -> Option<Result<PathBuf, String>> {
        self.stop_with_reason(End::Stopped)
    }

    /// Ends this take after the UI receives a terminal device failure, even if callbacks still send silence.
    pub(crate) fn interrupt_device(&mut self) -> Option<Result<PathBuf, String>> {
        self.stop_with_reason(End::DeviceFailed)
    }

    fn stop_with_reason(&mut self, reason: End) -> Option<Result<PathBuf, String>> {
        let active = self.active.take()?;
        self.controls.set_record_source(None);
        // Only the stopping thread waits. The worker keeps draining and no
        // audio callback takes a lock, waits for space, or does file I/O.
        while self.controls.record_blocks.load(Ordering::SeqCst) != 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let dropped = self.controls.record_dropped.swap(0, Ordering::Relaxed);
        Some(active.finish(reason, dropped))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(Err(error)) = self.stop() {
            eprintln!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_unix_time_to_a_calendar_date() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        // 2024-02-29 12:34:56 UTC.
        assert_eq!(civil_from_unix(1_709_210_096), (2024, 2, 29, 12, 34, 56));
    }

    #[test]
    fn records_samples_sent_while_active_into_a_wav() {
        let dir = tempfile::tempdir().unwrap();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = record_channel();
        tx.send(0.9).unwrap(); // stale, from before the recording
        let mut recorder = Recorder::new(rx, controls.clone());
        let path = recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        assert_eq!(controls.record_source(), Some(RecordSource::Guitar));
        for i in 0..800 {
            tx.send((i as f32 / 800.0) - 0.5).unwrap();
        }
        assert!(!path.exists());
        assert!(list_recordings(dir.path()).is_empty());
        assert_eq!(recorder.stop().unwrap().unwrap(), path);
        assert_eq!(controls.record_source(), None);
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, 8000);
        assert_eq!(reader.duration(), 800);
        let listed = list_recordings(dir.path());
        assert_eq!(listed.len(), 1);
        assert!((listed[0].duration_secs - 0.1).abs() < 1e-9);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    fn pcm(path: &Path) -> Vec<i16> {
        hound::WavReader::open(path).unwrap().into_samples().collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn same_timestamp_reservations_skip_old_takes_and_unowned_parts() {
        let dir = tempfile::tempdir().unwrap();
        let stem = "take-20261125-231502";
        let existing = dir.path().join(format!("{stem}.wav"));
        let stale = dir.path().join(format!("{stem}-2.part"));
        fs::write(&existing, b"previous take").unwrap();
        fs::write(&stale, b"interrupted take").unwrap();
        let (a, _open_a) = reserve_take(dir.path(), stem).unwrap();
        let (b, _open_b) = reserve_take(dir.path(), stem).unwrap();
        assert_eq!(a, dir.path().join(format!("{stem}-3.wav")));
        assert_eq!(b, dir.path().join(format!("{stem}-4.wav")));
        assert_eq!(fs::read(existing).unwrap(), b"previous take");
        assert_eq!(fs::read(stale).unwrap(), b"interrupted take");
    }

    #[test]
    fn a_destination_claimed_during_recording_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        let intended = recorder.start(dir.path(), RecordSource::Mix, 8000).unwrap();
        fs::write(&intended, b"claimed after Start").unwrap();
        tx.send(-1.0).unwrap();
        let actual = recorder.stop().unwrap().unwrap();
        assert_ne!(actual, intended);
        assert_eq!(fs::read(intended).unwrap(), b"claimed after Start");
        assert_eq!(pcm(&actual), [-i16::MAX]);
    }

    #[test]
    fn a_publish_error_keeps_the_finalized_part_and_reports_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        let intended = recorder.start(dir.path(), RecordSource::Mix, 8000).unwrap();
        tx.send(1.0).unwrap();
        // No permission or OS-specific failure simulation: the destination's
        // parent doesn't exist, while the reserved stage is still writable.
        recorder.active.as_mut().unwrap().path = dir.path().join("missing").join("take.wav");
        let error = recorder.stop().unwrap().unwrap_err();
        let part = intended.with_extension("part");
        assert!(error.contains(part.to_string_lossy().as_ref()), "{error}");
        assert_eq!(pcm(&part), [i16::MAX]);
        assert!(list_recordings(dir.path()).is_empty());
    }

    #[test]
    fn invalid_sample_rates_never_create_or_arm_a_take() {
        let dir = tempfile::tempdir().unwrap();
        let (_tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        for rate in [0, u32::MAX] {
            assert!(recorder.start(dir.path(), RecordSource::Guitar, rate).is_err());
            assert_eq!(recorder.controls.record_source(), None);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn empty_and_disconnected_takes_are_not_listed_as_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        assert!(recorder.stop().unwrap().is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

        let path = recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        tx.send(1.0).unwrap();
        drop(tx); // Disconnect is not an implicit successful Stop.
        let error = recorder.stop().unwrap().unwrap_err();
        let partial = path.with_extension("wav.partial");
        assert!(error.contains(partial.to_str().unwrap()), "{error}");
        assert_eq!(pcm(&partial), [i16::MAX]);
        assert!(!path.exists());
        assert!(list_recordings(dir.path()).is_empty());
    }

    #[test]
    fn stopped_callbacks_preserve_partial_audio_even_with_a_connected_sender() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        let path = recorder.start(dir.path(), RecordSource::Mix, 48_000).unwrap();
        tx.send(0.0).unwrap();
        tx.send(1.0).unwrap();
        // No more callbacks, but the app still owns the sender for the next device.
        let deadline = Instant::now() + Duration::from_secs(8);
        while !recorder.worker_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(recorder.worker_finished(), "the UI must be able to report a stalled stream");
        let error = recorder.stop().unwrap().unwrap_err();
        let partial = path.with_extension("wav.partial");
        assert!(error.contains(partial.to_str().unwrap()));
        assert_eq!(pcm(&partial), [0, i16::MAX]);
        assert!(list_recordings(dir.path()).is_empty());
        drop(tx);
    }

    #[test]
    fn device_interrupt_finalizes_pcm_while_the_output_keeps_sending_silence() {
        let dir = tempfile::tempdir().unwrap();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, controls.clone());
        let path = recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        RecordTap::begin(&controls, &tx).unwrap().send(1.0);

        // The input failed, but the live output callback still supplies zero-filled blocks.
        let (silent, ready) = bounded(1);
        let (error, zeros) = std::thread::scope(|scope| {
            let output = scope.spawn(|| {
                let mut zeros = 0;
                let deadline = Instant::now() + Duration::from_secs(5);
                while let Some(mut tap) = RecordTap::begin(&controls, &tx) {
                    tap.send(0.0);
                    drop(tap);
                    zeros += 1;
                    if zeros == 1 { silent.send(()).unwrap(); }
                    assert!(Instant::now() < deadline, "device interrupt never closed the tap");
                    std::thread::sleep(Duration::from_millis(1));
                }
                zeros
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let error = recorder.interrupt_device().unwrap().unwrap_err();
            (error, output.join().unwrap())
        });
        let partial = path.with_extension("wav.partial");
        assert!(error.contains("audio device failure") || error.contains("falha no dispositivo de áudio"), "{error}");
        assert!(error.contains(partial.to_str().unwrap()), "{error}");
        let mut expected = vec![0; 1 + zeros];
        expected[0] = i16::MAX;
        assert_eq!(pcm(&partial), expected);
        assert!(!path.exists() && list_recordings(dir.path()).is_empty());
        assert!(recorder.stop().is_none());

        recorder.start(dir.path(), RecordSource::Mix, 8000).unwrap();
        RecordTap::begin(&controls, &tx).unwrap().send(-1.0);
        assert_eq!(pcm(&recorder.stop().unwrap().unwrap()), [-i16::MAX]);
    }

    #[test]
    fn interrupting_an_empty_take_leaves_no_file_or_armed_tap() {
        let dir = tempfile::tempdir().unwrap();
        let (_tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        assert!(recorder.interrupt_device().is_none());
        recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        let error = recorder.interrupt_device().unwrap().unwrap_err();
        assert!([Language::English, Language::Portuguese].into_iter().any(|lang| {
            error == incomplete_message(lang, End::DeviceFailed, 0, None)
        }), "{error}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(recorder.controls.record_source(), None);
        assert!(recorder.interrupt_device().is_none());
    }

    #[test]
    fn stop_includes_the_tail_of_an_admitted_callback() {
        let dir = tempfile::tempdir().unwrap();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, controls.clone());
        let path = recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        let mut block = RecordTap::begin(&controls, &tx).unwrap();
        std::thread::scope(|scope| {
            let stopping = scope.spawn(|| recorder.stop().unwrap());
            let deadline = Instant::now() + Duration::from_secs(5);
            while controls.record_source().is_some() {
                assert!(Instant::now() < deadline, "Stop never closed the recording tap");
                std::thread::yield_now();
            }
            assert!(RecordTap::begin(&controls, &tx).is_none());
            block.send(-1.0);
            drop(block);
            assert_eq!(stopping.join().unwrap().unwrap(), path);
        });
        assert_eq!(pcm(&path), [-i16::MAX]);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Op { Write, Seek }

    /// Hook just the file I/O; use the real channel, worker, WAV header and Stop.
    struct TestSink(fs::File, Box<dyn FnMut(Op) -> io::Result<()> + Send>);

    impl Write for TestSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (self.1)(Op::Write)?;
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> { self.0.flush() }
    }

    impl Seek for TestSink {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            (self.1)(Op::Seek)?;
            self.0.seek(pos)
        }
    }

    #[test]
    fn overrun_counts_missing_frames_and_preserves_only_the_received_pcm() {
        let dir = tempfile::tempdir().unwrap();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = bounded(1);
        let mut recorder = Recorder::new(rx, controls.clone());
        let (arm, armed) = bounded(1);
        let (entered, paused) = bounded(1);
        let (release, resume) = bounded(1);
        let path = recorder.start_with_sink(dir.path(), RecordSource::Mix, 8000, |file| {
            TestSink(file, Box::new(move |op| {
                if op == Op::Write && armed.try_recv().is_ok() {
                    entered.send(()).unwrap();
                    resume.recv().unwrap();
                }
                Ok(())
            }))
        }).unwrap();
        arm.send(()).unwrap(); // Header has already been written.
        let mut tap = RecordTap::begin(&controls, &tx).unwrap();
        tap.send(1.0);
        paused.recv_timeout(Duration::from_secs(5)).unwrap();
        tap.send(-1.0); // Fits in the one-slot queue while the writer is paused.
        tap.send(0.25);
        tap.send(0.5);
        drop(tap);
        release.send(()).unwrap();
        let error = recorder.stop().unwrap().unwrap_err();
        assert!(error.contains("Dropped samples: 2") || error.contains("Amostras perdidas: 2"), "{error}");
        let partial = path.with_extension("wav.partial");
        assert!(error.contains(partial.to_str().unwrap()), "{error}");
        assert_eq!(pcm(&partial), [i16::MAX, -i16::MAX]);
        assert!(list_recordings(dir.path()).is_empty());

        recorder.start(dir.path(), RecordSource::Mix, 8000).unwrap();
        RecordTap::begin(&controls, &tx).unwrap().send(0.0);
        assert_eq!(pcm(&recorder.stop().unwrap().unwrap()), [0]); // Loss is per take.
    }

    #[test]
    fn device_interrupt_keeps_an_existing_writer_error_and_drop_count() {
        let dir = tempfile::tempdir().unwrap();
        let controls = Arc::new(AudioControls::default());
        let (tx, rx) = bounded(1);
        let mut recorder = Recorder::new(rx, controls.clone());
        let (arm, armed) = bounded(1);
        let path = recorder.start_with_sink(dir.path(), RecordSource::Guitar, 8000, |file| {
            TestSink(file, Box::new(move |op| {
                if op == Op::Write && armed.try_recv().is_ok() { Err(io::Error::other("injected write failure")) } else { Ok(()) }
            }))
        }).unwrap();
        arm.send(()).unwrap();
        tx.send(0.25).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !recorder.worker_finished() {
            assert!(Instant::now() < deadline, "writer did not report the injected failure");
            std::thread::yield_now();
        }
        let mut tap = RecordTap::begin(&controls, &tx).unwrap();
        tap.send(0.5); // Left in the one-slot queue after the writer failed.
        tap.send(0.75); // Dropped.
        drop(tap);
        let error = recorder.interrupt_device().unwrap().unwrap_err();
        let part = path.with_extension("part");
        assert!(error.contains("injected write failure") && error.contains(part.to_str().unwrap()), "{error}");
        assert!([Language::English, Language::Portuguese].into_iter().any(|lang| {
            error.starts_with(incomplete_reason(lang, End::DeviceFailed, 1).as_str())
        }), "{error}");
        assert!(part.is_file() && !path.exists() && !path.with_extension("wav.partial").exists());

        recorder.start(dir.path(), RecordSource::Guitar, 8000).unwrap();
        RecordTap::begin(&controls, &tx).unwrap().send(-1.0);
        assert_eq!(pcm(&recorder.stop().unwrap().unwrap()), [-i16::MAX]);
    }

    #[test]
    fn sample_write_and_header_finalize_failures_never_publish_a_wav() {
        for fault in [Op::Write, Op::Seek] {
            let dir = tempfile::tempdir().unwrap();
            let (tx, rx) = record_channel();
            let mut recorder = Recorder::new(rx, Arc::default());
            let armed = Arc::new(AtomicBool::new(false));
            let fail = armed.clone();
            let path = recorder.start_with_sink(dir.path(), RecordSource::Guitar, 8000, |file| {
                TestSink(file, Box::new(move |op| {
                    if op == fault && fail.load(Ordering::Acquire) {
                        Err(io::Error::other("injected I/O failure"))
                    } else {
                        Ok(())
                    }
                }))
            }).unwrap();
            tx.send(0.25).unwrap();
            armed.store(true, Ordering::Release);
            tx.send(-0.5).unwrap();
            let error = recorder.stop().unwrap().unwrap_err();
            let part = path.with_extension("part");
            assert!(error.contains("injected I/O failure") && error.contains(part.to_string_lossy().as_ref()), "{error}");
            assert!(part.is_file() && !path.exists());
            assert!(list_recordings(dir.path()).is_empty());
            assert_eq!(recorder.controls.record_source(), None);
        }
    }

    #[test]
    fn listing_does_not_trust_a_pcm_length_past_end_of_file() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = record_channel();
        let mut recorder = Recorder::new(rx, Arc::default());
        recorder.start(dir.path(), RecordSource::Mix, 8000).unwrap();
        tx.send(1.0).unwrap();
        let path = recorder.stop().unwrap().unwrap();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
        drop(file);
        assert_eq!(hound::WavReader::open(path).unwrap().duration(), 1); // Header alone looks OK.
        assert!(list_recordings(dir.path()).is_empty());
    }

    #[test]
    fn size_limit_finalizes_the_prefix_without_claiming_a_complete_take() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("limit.part");
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let writer = hound::WavWriter::create(&part, spec).unwrap();
        let (tx, rx) = bounded(3);
        for sample in [1.0, -1.0, 0.5] { tx.send(sample).unwrap(); }
        // Exercise the real limit branch without allocating a 4 GiB fixture.
        let written = write_take(writer, rx, &AtomicBool::new(true), 2).unwrap();
        assert_eq!((written.frames, written.end), (2, End::SizeLimit));
        assert_eq!(pcm(&part), [i16::MAX, -i16::MAX]);
    }

    #[test]
    fn incomplete_notifications_explain_loss_and_recovery_in_both_languages() {
        let path = Path::new("take.wav.partial");
        for (lang, expected, device, empty) in [
            (
                Language::English, "Recording input disconnected. Dropped samples: 3. Available audio: take.wav.partial",
                "Recording interrupted by an audio device failure. Dropped samples: 3. Available audio: take.wav.partial",
                "Incomplete take. No audio was saved.",
            ),
            (
                Language::Portuguese, "A entrada da gravação foi desconectada. Amostras perdidas: 3. Áudio disponível: take.wav.partial",
                "Gravação interrompida por falha no dispositivo de áudio. Amostras perdidas: 3. Áudio disponível: take.wav.partial",
                "Gravação incompleta. Nenhum áudio foi salvo.",
            ),
        ] {
            assert_eq!(incomplete_message(lang, End::Disconnected, 3, Some(path)), expected);
            assert_eq!(incomplete_message(lang, End::DeviceFailed, 3, Some(path)), device);
            assert_eq!(incomplete_message(lang, End::Stopped, 0, None), empty);
        }
    }
}
