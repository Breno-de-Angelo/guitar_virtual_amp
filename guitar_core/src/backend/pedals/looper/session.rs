use super::{Engine, Span, View};
use crate::shared::{
    i18n::tr,
    pedals::{LOOPER_LAYERS, LOOPER_MAX_SECONDS, LooperCommand, LooperParams},
};
use crossbeam::{atomic::AtomicCell, queue::ArrayQueue};
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicUsize, Ordering, fence},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LooperIssue {
    SampleRate,
    Capacity,
    Meter,
    TooLong,
    FixedInProgress,
    OverdubMode,
    Empty,
    Full,
    Writing,
    NoRedo,
    ClockChanged,
}

impl LooperIssue {
    pub fn message(self) -> &'static str {
        match self {
            Self::SampleRate => tr(
                "The looper needs a sample rate between 1 and 384000 Hz.",
                "O looper precisa de uma taxa de amostragem entre 1 e 384000 Hz.",
            ),
            Self::Capacity => tr(
                "Not enough prepared loop storage at this rate. Shorten the take or clear the loop and prepare it again.",
                "A memória preparada não basta para essa taxa. Encurte a tomada ou apague o loop e prepare-o de novo.",
            ),
            Self::Meter => tr(
                "Fixed bars need a tempo and meter. Choose beats per bar in the metronome.",
                "Compassos fixos precisam de andamento e métrica. Escolha os tempos por compasso no metrônomo.",
            ),
            Self::TooLong => tr(
                "These bars exceed 60 seconds. Choose fewer bars or a faster tempo.",
                "Esses compassos passam de 60 segundos. Escolha menos compassos ou aumente o andamento.",
            ),
            Self::FixedInProgress => tr(
                "This take plays automatically after the last bar. Stop cancels it.",
                "A tomada toca automaticamente depois do último compasso. Parar cancela a gravação.",
            ),
            Self::OverdubMode => tr(
                "Overdub needs forward playback at normal speed.",
                "Para gravar por cima, toque para a frente em velocidade normal.",
            ),
            Self::Empty => tr("There is no recorded layer.", "Não há camada gravada."),
            Self::Full => tr(
                "All four layers are in use. Undo a layer before another overdub.",
                "As quatro camadas estão em uso. Desfaça uma camada antes de gravar por cima.",
            ),
            Self::Writing => tr(
                "Finish recording or overdubbing first.",
                "Termine a gravação ou a sobreposição primeiro.",
            ),
            Self::ClockChanged => tr(
                "Tempo or meter changed. Arm the loop again.",
                "O andamento ou a métrica mudou. Arme o loop de novo.",
            ),
            Self::NoRedo => tr("There is no layer to redo.", "Não há camada para refazer."),
        }
    }
}

/// Last transport accepted by the audio thread. Length and target are source
/// frames (half-speed output has twice as many frames). `layers` includes an
/// open overdub; during a first recording the base is not sealed yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LooperStatus {
    pub command: LooperCommand,
    /// The existing transport still runs; the new punch hasn't captured any audio.
    pub armed: bool,
    pub layers: usize,
    pub redo_layers: usize,
    pub length_samples: usize,
    /// Source position of the next frame, in half-frame units (no half-speed drift).
    pub phase: usize,
    /// First-take auto-play boundary, including the limit for free recording.
    pub target_samples: usize,
    pub sample_rate: u32,
    pub bpm: f32,
    pub beats_per_bar: u32,
    pub bars: u8,
    pub half_speed: bool,
    pub reverse: bool,
    pub levels: [f32; LOOPER_LAYERS],
    pub issue: Option<LooperIssue>,
}

impl Default for LooperStatus {
    fn default() -> Self {
        Self {
            command: LooperCommand::Idle,
            armed: false,
            layers: 0,
            redo_layers: 0,
            length_samples: 0,
            phase: 0,
            target_samples: 0,
            sample_rate: 0,
            bpm: 120.0,
            beats_per_bar: 4,
            bars: 0,
            half_speed: false,
            reverse: false,
            levels: [1.0; LOOPER_LAYERS],
            issue: None,
        }
    }
}

impl LooperStatus {
    pub fn is_writing(self) -> bool {
        self.armed || matches!(self.command, LooperCommand::Record | LooperCommand::Overdub)
    }
    pub fn can_undo(self) -> bool {
        self.layers > 0 && !self.is_writing()
    }
    pub fn can_redo(self) -> bool {
        self.redo_layers > 0 && !self.is_writing()
    }
    pub fn can_overdub(self) -> bool {
        self.can_undo() && self.layers < LOOPER_LAYERS && !self.reverse && !self.half_speed
    }
    pub fn can_export(self) -> bool {
        self.layers > 0 && self.length_samples > 0 && !self.is_writing()
    }
}

/// Only small, native-width atomic cells are used; never let AtomicCell silently
/// substitute its slow-path lock on an audio target.
const _: () = {
    assert!(AtomicCell::<LooperCommand>::is_lock_free());
    assert!(AtomicCell::<Option<LooperIssue>>::is_lock_free());
    assert!(AtomicCell::<usize>::is_lock_free());
    assert!(AtomicCell::<u32>::is_lock_free());
    assert!(AtomicCell::<u8>::is_lock_free());
    assert!(AtomicCell::<f32>::is_lock_free());
    assert!(AtomicCell::<bool>::is_lock_free());
};

// The worker/UI sees only published atomics, never the checked-out Engine.
// Setters publish O(LOOPER_LAYERS) scalars. In steady-state playback no
// metadata beyond the playhead (once per rendered block) is written. While
// recording, length is published as it grows.
#[derive(Default)]
struct Published {
    command: AtomicCell<LooperCommand>,
    armed: AtomicCell<bool>,
    layers: AtomicCell<usize>,
    redo: AtomicCell<usize>,
    len: AtomicCell<usize>,
    phase: AtomicUsize,
    target: AtomicCell<usize>,
    rate: AtomicCell<u32>,
    bpm: AtomicCell<f32>,
    beats: AtomicCell<u32>,
    bars: AtomicCell<u8>,
    half: AtomicCell<bool>,
    reverse: AtomicCell<bool>,
    levels: [AtomicCell<f32>; LOOPER_LAYERS],
    issue: AtomicCell<Option<LooperIssue>>,
    starts: [AtomicCell<usize>; LOOPER_LAYERS],
    written: [AtomicCell<usize>; LOOPER_LAYERS],
    fade: AtomicCell<usize>,
}

impl Published {
    fn store(&self, view: &View) {
        let s = &view.status;
        self.command.store(s.command);
        self.armed.store(s.armed);
        self.layers.store(s.layers);
        self.redo.store(s.redo_layers);
        self.len.store(s.length_samples);
        self.target.store(s.target_samples);
        self.rate.store(s.sample_rate);
        self.bpm.store(s.bpm);
        self.beats.store(s.beats_per_bar);
        self.bars.store(s.bars);
        self.half.store(s.half_speed);
        self.reverse.store(s.reverse);
        self.issue.store(s.issue);
        self.fade.store(view.fade);
        for k in 0..LOOPER_LAYERS {
            self.levels[k].store(s.levels[k]);
            self.starts[k].store(view.spans[k].start);
            self.written[k].store(view.spans[k].written);
        }
    }

    fn load(&self) -> View {
        View {
            status: LooperStatus {
                command: self.command.load(),
                armed: self.armed.load(),
                layers: self.layers.load(),
                redo_layers: self.redo.load(),
                length_samples: self.len.load(),
                phase: self.phase.load(Ordering::Relaxed),
                target_samples: self.target.load(),
                sample_rate: self.rate.load(),
                bpm: self.bpm.load(),
                beats_per_bar: self.beats.load(),
                bars: self.bars.load(),
                half_speed: self.half.load(),
                reverse: self.reverse.load(),
                issue: self.issue.load(),
                levels: std::array::from_fn(|k| self.levels[k].load()),
            },
            spans: std::array::from_fn(|k| Span {
                start: self.starts[k].load(),
                written: self.written[k].load(),
            }),
            fade: self.fade.load(),
        }
    }
}

pub(super) struct Storage {
    pub(super) capacity: usize,
    samples: Box<[AtomicI64]>,
    // Single writer, including its playhead + input edge cursors. A new chain
    // can acquire it only after its predecessor gives it back in Drop.
    pub(super) engines: ArrayQueue<Engine>,
    revision: AtomicUsize,
    published: Published,
}

impl Storage {
    pub(super) fn begin_edit(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed); // odd
        // Bracket relaxed sample writes. A reader observing *any* reused
        // sample must see the invalidation before its final version check.
        fence(Ordering::Release);
    }
    pub(super) fn finish_edit(&self, view: &View) {
        self.published.store(view);
        self.revision.fetch_add(1, Ordering::Release); // even
    }
    pub(super) fn publish_phase(&self, phase: usize) {
        // Telemetry only: advancing playback must not invalidate WAV exports.
        self.published.phase.store(phase, Ordering::Relaxed);
    }
    pub(super) fn set_length(&self, len: usize) {
        self.published.len.store(len);
    }
    pub(super) fn read(&self, layer: usize, frame: usize) -> i64 {
        self.samples[layer * self.capacity + frame].load(Ordering::Relaxed)
    }
    pub(super) fn write(&self, layer: usize, frame: usize, value: i64) {
        self.samples[layer * self.capacity + frame].store(value, Ordering::Relaxed);
    }
    pub(super) fn unchanged(&self, revision: usize) -> bool {
        fence(Ordering::Acquire);
        self.revision.load(Ordering::Relaxed) == revision
    }
    pub(super) fn try_view(&self) -> Option<(usize, View)> {
        let v = self.revision.load(Ordering::Acquire);
        if v % 2 != 0 {
            return None;
        }
        let view = self.published.load();
        self.unchanged(v).then_some((v, view))
    }
}

/// Cheap, identity-bearing handle. There is no global looper or audio device.
#[derive(Clone)]
pub struct LooperSession(pub(super) Arc<Storage>);

impl fmt::Debug for LooperSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LooperSession").finish_non_exhaustive()
    }
}
impl PartialEq for LooperSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl LooperSession {
    fn allocate(capacity: usize) -> Result<Self, &'static str> {
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(capacity * LOOPER_LAYERS)
            .map_err(|_| {
                tr(
                    "Could not reserve looper memory.",
                    "Não foi possível reservar memória para o looper.",
                )
            })?;
        // Intentionally non-zero: materialize writable pages on the preparing
        // thread, not via copy-on-write zero-page faults during the first take.
        // Length/span checks ensure unrecorded cells cannot enter the signal.
        samples.resize_with(capacity * LOOPER_LAYERS, || AtomicI64::new(1));
        let engine = Engine::default();
        let published = Published::default();
        published.store(&engine.view);
        let engines = ArrayQueue::new(1);
        let _ = engines.push(engine);
        Ok(Self(Arc::new(Storage {
            capacity,
            samples: samples.into_boxed_slice(),
            engines,
            revision: AtomicUsize::new(0),
            published,
        })))
    }

    pub(crate) fn prepare(
        p: &mut LooperParams,
        rate: u32,
        bpm: f32,
        beats: u32,
    ) -> Result<(), &'static str> {
        if !(1..=384_000).contains(&rate) {
            return Err(LooperIssue::SampleRate.message());
        }
        let capacity = (rate * LOOPER_MAX_SECONDS) as usize;
        // Device change: don't discard existing audio just to grow a buffer.
        // Smaller takes still work; an oversized replacement reports Capacity.
        // Once clear, a new preparation can expand to the full new-rate limit.
        let prepare = p.session.as_ref().is_none_or(|session| {
            session.0.capacity < capacity && {
                let s = session.status();
                !s.is_writing() && s.layers == 0 && s.redo_layers == 0
            }
        });
        if prepare {
            Self::reserve(p, capacity)?;
        }
        p.timing = (rate, bpm, beats);
        Ok(())
    }

    /// Only called for an explicit Record press. Validate before replacing
    /// any live audio; a 1-bar loop doesn't need 60 seconds of storage.
    pub(crate) fn arm(
        p: &mut LooperParams,
        rate: u32,
        bpm: f32,
        beats: u32,
    ) -> Result<(), &'static str> {
        if !(1..=384_000).contains(&rate) {
            return Err(LooperIssue::SampleRate.message());
        }
        p.timing = (rate, bpm, beats);
        let mut capacity = super::recording_target(p).map_err(LooperIssue::message)?;
        if p.bars > 0 && p.next_bar {
            // Rounding two actual downbeats can yield one more frame than
            // rounding an isolated bar length. No allocation at beat one.
            capacity = (capacity + 1).min((rate * LOOPER_MAX_SECONDS) as usize);
        }
        if p.session.as_ref().is_none_or(|s| s.0.capacity < capacity) {
            Self::reserve(p, capacity)?;
        }
        Ok(())
    }

    fn reserve(p: &mut LooperParams, capacity: usize) -> Result<(), &'static str> {
        let session = Self::allocate(capacity)?;
        // The callback may drop the last chain/description during removal.
        // Keep one off-thread owner so that never reclaims the sample bank.
        // No callback notification, queue, OS wake or global device needed.
        let bank = session.0.clone();
        std::thread::Builder::new()
            .name("looper-storage".into())
            .spawn(move || {
                while Arc::strong_count(&bank) > 1 {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            })
            .map_err(|_| {
                tr(
                    "Could not start the looper memory worker.",
                    "Não foi possível iniciar a tarefa de memória do looper.",
                )
            })?;
        p.session = Some(session);
        Ok(())
    }

    pub(super) fn isolated(p: &LooperParams) -> Option<Self> {
        if !(1..=384_000).contains(&p.timing.0) {
            return None;
        }
        // No UI or live owner, but identical transport/mixing rules. Allocate
        // on explicit offline Record setup, never inside apply_effect.
        Self::allocate(super::recording_target(p).ok()?).ok()
    }

    /// Whether this bank has ever accepted a punch. A waiting replacement
    /// uses this to choose the audible bank without acquiring the DSP writer.
    pub(crate) fn punched(&self) -> bool {
        self.0.published.rate.load() > 0
    }

    /// UI thread. Retry only a tiny metadata publication, never a take/sample copy.
    pub fn status(&self) -> LooperStatus {
        loop {
            if let Some((_, v)) = self.0.try_view() {
                return v.status;
            }
            std::hint::spin_loop();
        }
    }
}
