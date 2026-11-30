//! Timestamped MIDI input. On desktop a single lazy worker owns all OS handles, including
//! their (potentially blocking) destruction. Without `refresh`/`connect` there are no probes.

use std::sync::Arc;
#[cfg(not(target_os = "android"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crossbeam::queue::ArrayQueue;

use crate::shared::midi::{MidiTrigger, wire::MidiEvent};

const QUEUE_CAPACITY: usize = 1024;
const SENSE_TIMEOUT_US: u64 = 300_000; // MIDI Active Sensing, armed only by a received 0xFE.
const SENSE_SILENT: u64 = u64::MAX;

/// A separate, fixed-size inbox per connection. An old callback can never write to a new
/// connection's inbox. Within an inbox each lost event ends an epoch: we cannot know whether
/// it was a release, so the consumer must invalidate state, not replay the surviving presses.
struct Inbox {
    events: ArrayQueue<(u64, u64, MidiEvent)>, // loss epoch, capture microseconds, event
    loss: AtomicU64,
    origin: Instant,
    // 0 = no heartbeat contract; otherwise the local deadline or SENSE_SILENT. Never
    // compare midir timestamps with the UI clock: their epochs are unrelated.
    sense_until: AtomicU64,
    #[cfg(not(target_os = "android"))]
    retired: AtomicBool,
}

impl Default for Inbox {
    fn default() -> Self {
        Self {
            events: ArrayQueue::new(QUEUE_CAPACITY),
            loss: AtomicU64::new(0),
            origin: Instant::now(),
            sense_until: AtomicU64::new(0),
            #[cfg(not(target_os = "android"))]
            retired: AtomicBool::new(false),
        }
    }
}

impl Inbox {
    fn elapsed_us(&self) -> u64 { self.origin.elapsed().as_micros() as u64 }

    /// Called once per nonempty packet. Returns whether the decoder must forget running
    /// status. After timeout any control works immediately; only another FE re-arms sensing.
    fn activity(&self, now: u64, heartbeat: bool) -> bool {
        let mut old = self.sense_until.load(Ordering::Acquire);
        loop {
            if old == 0 && !heartbeat { return false; }
            let expired = old != 0 && old != SENSE_SILENT && now >= old;
            let next = if (old == SENSE_SILENT || expired) && !heartbeat {
                0
            } else {
                now.saturating_add(SENSE_TIMEOUT_US).min(SENSE_SILENT - 1)
            };
            match self.sense_until.compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    // If the UI slept through the silence, retire the old stream before
                    // enqueuing the first new control. Never replay a pre-gap held press.
                    if expired { self.loss.fetch_add(1, Ordering::AcqRel); }
                    return expired || old == SENSE_SILENT;
                }
                Err(current) => old = current,
            }
        }
    }

    /// Observe liveness before decoding the packet. Heartbeats do not consume queue slots,
    /// overwrite the played-control monitor or accidentally satisfy Learn.
    fn packet(&self, decoder: &mut crate::shared::midi::wire::MidiDecoder, stamp: u64, now: u64, bytes: &[u8]) {
        if bytes.is_empty() { return; }
        if self.activity(now, bytes.contains(&0xFE)) { *decoder = Default::default(); }
        for &byte in bytes {
            if let Some(event) = decoder.push(byte) { self.push(stamp, event); }
        }
    }

    fn expire_sense(&self, now: u64) {
        let until = self.sense_until.load(Ordering::Acquire);
        if until != 0 && until != SENSE_SILENT && now >= until
            && self.sense_until.compare_exchange(until, SENSE_SILENT, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.loss.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn push(&self, micros: u64, event: MidiEvent) {
        let epoch = self.loss.load(Ordering::Acquire);
        if self.events.push((epoch, micros, event)).is_err() {
            self.loss.fetch_add(1, Ordering::AcqRel);
        }
    }
}

pub struct MidiInputManager {
    wanted: Option<Arc<str>>,
    connected: bool,
    ports: Vec<String>,
    error: Option<String>,
    scan_error: Option<String>,
    inbox: Arc<Inbox>,
    seen_loss: u64,
    generation: u64,
    injection_origin: Instant,
    #[cfg(not(target_os = "android"))]
    io: desktop::DeviceIo,
}

impl Default for MidiInputManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiInputManager {
    /// Idle until a port or a scan is requested; does not initialize midir or start a thread.
    pub fn new() -> Self {
        Self {
            wanted: None,
            connected: false,
            ports: Vec::new(),
            error: None,
            scan_error: None,
            inbox: Arc::default(),
            seen_loss: 0,
            generation: 0,
            injection_origin: Instant::now(),
            #[cfg(not(target_os = "android"))]
            io: desktop::DeviceIo::default(),
        }
    }

    /// Requests the port asynchronously. `Ok` means scheduled, not opened; `port` and `error`
    /// reflect the result once `poll` or `refresh` collects it. Persist the *desired* name.
    pub fn connect(&mut self, port_name: &str) -> Result<(), String> {
        self.request(Some(port_name), true)
    }

    /// Stops dispatch from the previous input immediately. Closing hardware is a worker job.
    pub fn disconnect(&mut self) {
        self.select(None);
        #[cfg(not(target_os = "android"))]
        self.io.close();
    }

    pub fn port(&self) -> Option<&str> {
        if self.connected { self.wanted.as_deref() } else { None }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The USB port may still exist when the DIN cable between interface and board is lost.
    pub fn active_sense_lost(&self) -> bool {
        self.inbox.sense_until.load(Ordering::Acquire) == SENSE_SILENT
    }

    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    pub fn scan_error(&self) -> Option<&str> {
        self.scan_error.as_deref()
    }

    /// Call while a port is wanted or the MIDI page is visible. `None` requests a list only.
    /// `force` bypasses the two-second throttle but coalesces with an in-flight scan. No
    /// enumerating, opening or closing a port on the caller's thread.
    pub fn refresh(&mut self, wanted: Option<&str>, force: bool) {
        let _ = self.request(wanted, force);
    }

    fn request(&mut self, wanted: Option<&str>, force: bool) -> Result<(), String> {
        let changed = self.wanted.as_deref() != wanted;
        if changed {
            self.select(wanted);
        }
        #[cfg(not(target_os = "android"))]
        {
            self.receive_report();
            if let Err(e) = self.io.scan(self.wanted.as_ref(), changed || force) {
                self.apply(desktop::Report::failed(e.clone()));
                return Err(e);
            }
            Ok(())
        }
        #[cfg(target_os = "android")]
        {
            let _ = force;
            if wanted.is_some() {
                let message = crate::shared::i18n::tr(
                    "MIDI is not supported on Android yet",
                    "MIDI ainda não é suportado no Android",
                );
                self.error.get_or_insert_with(|| message.to_owned());
                return Err(message.to_owned());
            }
            Ok(())
        }
    }

    fn select(&mut self, wanted: Option<&str>) {
        // The allocation also identifies this particular selection, even after A -> B -> A.
        self.wanted = wanted.map(Arc::from);
        self.connected = false;
        self.error = None;
        self.replace_inbox(Arc::default());
        #[cfg(not(target_os = "android"))]
        self.io.forget_reply();
    }

    fn replace_inbox(&mut self, inbox: Arc<Inbox>) {
        self.inbox = inbox;
        self.seen_loss = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    #[cfg(not(target_os = "android"))]
    fn receive_report(&mut self) {
        if let Some(report) = self.io.take_report() {
            self.apply(report);
        }
        // The worker may already be closing an unplugged device or opening its replacement.
        // Don't wait for a slow driver call to finish before releasing momentaries.
        if self.connected && self.inbox.retired.load(Ordering::Acquire) {
            self.connected = false;
            self.replace_inbox(Arc::default());
        }
    }

    #[cfg(not(target_os = "android"))]
    fn apply(&mut self, report: desktop::Report) {
        self.scan_error = None;
        self.ports = report.ports.unwrap_or_else(|error| {
            self.scan_error = Some(error);
            Vec::new()
        });
        self.error = None;
        let input = report.input.unwrap_or_else(|error| {
            self.error = Some(error);
            None
        });
        if let Some(inbox) = input {
            if !Arc::ptr_eq(&inbox, &self.inbox) {
                self.replace_inbox(inbox);
            }
            self.connected = true;
        } else if self.connected {
            self.connected = false;
            self.replace_inbox(Arc::default());
        }
    }

    /// Invalidation token, not a count of devices. Read *after* `poll` and before applying
    /// its batch. On change, release held momentaries and reset mapping/clock state first.
    /// Only the UI-facing manager publishes generations, so the token is stable for the batch.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Drains at most one queue capacity in arrival order, using the callback's timestamps,
    /// not the time of this frame. May also publish a completed connection/drop or overflow.
    pub fn poll(&mut self) -> Vec<(u64, MidiEvent)> {
        #[cfg(not(target_os = "android"))]
        self.receive_report();

        self.inbox.expire_sense(self.inbox.elapsed_us());
        let epoch = self.inbox.loss.load(Ordering::Acquire);
        let mut batch = Vec::new();
        for _ in 0..QUEUE_CAPACITY {
            let Some((tag, micros, event)) = self.inbox.events.pop() else { break };
            if tag == epoch {
                batch.push((micros, event));
            }
        }
        let after = self.inbox.loss.load(Ordering::Acquire);
        if after != epoch {
            batch.clear(); // A release may have been lost while we were draining this batch.
        }
        if after != self.seen_loss {
            self.seen_loss = after;
            self.generation = self.generation.wrapping_add(1);
        }
        batch
    }

    /// Synthetic input on a manager-local monotonic clock (no hardware required).
    pub fn inject(&self, trigger: MidiTrigger, value: u8) {
        self.inject_event(self.injection_origin.elapsed().as_micros() as u64, MidiEvent::Input(trigger, value));
    }

    /// Feed an offline packet into the same decoder and link supervision as a midir callback.
    /// Keep one decoder per simulated device so partial messages and running status survive.
    pub fn inject_packet(&self, decoder: &mut crate::shared::midi::wire::MidiDecoder, micros: u64, bytes: &[u8]) {
        self.inbox.packet(decoder, micros, self.inbox.elapsed_us(), bytes);
    }

    pub fn inject_event(&self, micros: u64, event: MidiEvent) {
        self.inbox.activity(self.inbox.elapsed_us(), false);
        self.inbox.push(micros, event);
    }
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use super::Inbox;
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use crossbeam::channel::{Receiver, Sender, TryRecvError, bounded};
    use crossbeam::queue::ArrayQueue;

    use crate::shared::i18n::tr;

    const SCAN_INTERVAL: Duration = Duration::from_secs(2);

    pub(super) struct Report {
        pub ports: Result<Vec<String>, String>,
        pub input: Result<Option<Arc<Inbox>>, String>,
    }

    impl Report {
        pub(super) fn failed(error: String) -> Self {
            Self { ports: Err(error), input: Ok(None) }
        }
    }

    enum Job {
        Scan { wanted: Option<Arc<str>>, reply: Sender<Report> },
        Close,
        Shutdown,
    }

    struct Worker {
        next: Arc<ArrayQueue<Job>>,
        thread: JoinHandle<()>,
    }

    impl Worker {
        fn start() -> Result<Self, String> {
            // One job running, one replaceable pending job. Repeated port selections cannot
            // create extra threads or build a backlog behind a slow or wedged driver.
            let next = Arc::new(ArrayQueue::new(1));
            let jobs = Arc::clone(&next);
            let thread = thread::Builder::new()
                .name("midi-input".into())
                .spawn(move || {
                    let mut live = None;
                    loop {
                        match jobs.pop() {
                            Some(Job::Scan { wanted, reply }) => {
                                let _ = reply.try_send(scan_ports(&mut live, wanted));
                            }
                            Some(Job::Close) => live = None,
                            Some(Job::Shutdown) => break,
                            None => thread::park(),
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(Self { next, thread })
        }

        fn replace(&self, job: Job) {
            let _ = self.next.force_push(job);
            self.thread.thread().unpark();
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            self.replace(Job::Shutdown); // Never join a thread that may be inside a driver call.
        }
    }

    #[derive(Default)]
    pub(super) struct DeviceIo {
        worker: Option<Worker>,
        pending: Option<Receiver<Report>>,
        last_scan: Option<Instant>,
    }

    impl DeviceIo {
        pub(super) fn forget_reply(&mut self) {
            self.pending = None; // Per-request one-shot: even an already queued old reply is gone.
        }

        pub(super) fn close(&self) {
            if let Some(worker) = &self.worker {
                worker.replace(Job::Close);
            }
        }

        pub(super) fn scan(&mut self, wanted: Option<&Arc<str>>, force: bool) -> Result<(), String> {
            if self.pending.is_some() || (!force && self.last_scan.is_some_and(|t| t.elapsed() < SCAN_INTERVAL)) {
                return Ok(());
            }
            self.last_scan = Some(Instant::now()); // Also throttle failed attempts to start a worker.
            let (reply, rx) = bounded(1);
            let job = Job::Scan { wanted: wanted.cloned(), reply };
            match &self.worker {
                Some(worker) => worker.replace(job),
                None => self.worker.insert(Worker::start()?).replace(job),
            }
            self.pending = Some(rx);
            Ok(())
        }

        pub(super) fn take_report(&mut self) -> Option<Report> {
            if self.worker.as_ref().is_some_and(|w| w.thread.is_finished()) {
                self.worker = None;
                self.pending = None;
                self.last_scan = Some(Instant::now());
                return Some(Report::failed(
                    tr("MIDI device worker stopped", "A tarefa de dispositivos MIDI parou").into(),
                ));
            }
            let report = match self.pending.as_ref()?.try_recv() {
                Ok(report) => report,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    Report::failed(tr("MIDI scan interrupted", "Busca por MIDI interrompida").into())
                }
            };
            self.pending = None;
            self.last_scan = Some(Instant::now());
            Some(report)
        }
    }

    // Lives entirely on the worker; neither the snapshot nor a queued job owns a driver handle.
    struct Live<P, C> {
        selection: Arc<str>,
        port: P,
        inbox: Arc<Inbox>,
        _connection: C,
    }

    impl<P, C> Drop for Live<P, C> {
        fn drop(&mut self) {
            // Drop runs before `_connection` is destroyed (and potentially joins a driver thread).
            self.inbox.retired.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// ALSA's midir backend appends " client:port" to the device/endpoint names. USB
    /// unplug/replug may assign a new client number. Keep the endpoint name AND port; never
    /// guess between two candidates. Other backends' names are opaque.
    #[cfg(target_os = "linux")]
    fn alsa_endpoint(name: &str) -> Option<(&str, u32)> {
        let (names, address) = name.rsplit_once(' ')?;
        let (client, port) = address.split_once(':')?;
        if !names.contains(':') { return None; }
        client.parse::<u32>().ok()?;
        Some((names, port.parse().ok()?))
    }

    fn replug_match(wanted: &str, name: &str) -> bool {
        #[cfg(target_os = "linux")]
        { alsa_endpoint(wanted).is_some_and(|key| Some(key) == alsa_endpoint(name)) }
        #[cfg(not(target_os = "linux"))]
        { let _ = (wanted, name); false }
    }

    /// Apply a single enumeration. Keep an existing handle only for the same selection AND
    /// the same OS port. Never route controls to a different device on an ambiguous name.
    fn reconcile<P: PartialEq, C>(
        live: &mut Option<Live<P, C>>,
        wanted: Option<Arc<str>>,
        entries: Vec<(String, P)>,
        open: impl FnOnce(&P, Arc<Inbox>) -> Result<C, String>,
    ) -> Report {
        let mut ports: Vec<_> = entries.iter().map(|(name, _)| name.clone()).collect();
        ports.sort_unstable();
        ports.dedup();
        let input = (|| {
            let Some(wanted) = wanted else { return Ok(None) };
            let exact = entries.iter().any(|(name, _)| name == wanted.as_ref());
            let mut found = entries.into_iter().filter(|(name, _)| {
                if exact { name == wanted.as_ref() } else { replug_match(&wanted, name) }
            });
            let Some((actual_name, port)) = found.next() else {
                return Err(crate::trf!("MIDI port \"{wanted}\" not found", "Porta MIDI \"{wanted}\" não encontrada"));
            };
            if found.next().is_some() {
                return Err(crate::trf!(
                    "More than one MIDI port is named \"{wanted}\"",
                    "Mais de uma porta MIDI tem o nome \"{wanted}\""
                ));
            }
            if !exact {
                // Keep the saved profile selected instead of offering the re-numbered device
                // as a second, unmapped controller in the picker.
                if let Some(item) = ports.iter_mut().find(|name| **name == actual_name) {
                    *item = wanted.to_string();
                }
            }
            if let Some(old) = live.as_ref()
                && Arc::ptr_eq(&old.selection, &wanted)
                && old.port == port
            {
                return Ok(Some(Arc::clone(&old.inbox)));
            }
            *live = None; // Release exclusive devices before trying to open them again.
            let inbox = Arc::<Inbox>::default();
            let connection = open(&port, Arc::clone(&inbox))?;
            *live = Some(Live { selection: wanted, port, inbox: Arc::clone(&inbox), _connection: connection });
            Ok(Some(inbox))
        })();
        if !matches!(&input, Ok(Some(_))) {
            *live = None;
        }
        Report { ports: Ok(ports), input }
    }

    #[cfg(not(test))]
    type HardwarePort = Live<midir::MidiInputPort, midir::MidiInputConnection<crate::shared::midi::wire::MidiDecoder>>;

    #[cfg(not(test))]
    fn scan_ports(live: &mut Option<HardwarePort>, wanted: Option<Arc<str>>) -> Report {
        use crate::shared::midi::wire::MidiDecoder;

        let mut input = match midir::MidiInput::new("Guitar Virtual Amp") {
            Ok(input) => input,
            Err(e) => {
                *live = None;
                return Report::failed(e.to_string());
            }
        };
        input.ignore(midir::Ignore::None); // FE arms link supervision; it is never dispatched as a control.
        let ports = input.ports().into_iter().filter_map(|p| input.port_name(&p).ok().map(|name| (name, p))).collect();
        reconcile(live, wanted, ports, |port, inbox| {
            input
                .connect(
                    port,
                    "gva-in",
                    move |micros, bytes, decoder| inbox.packet(decoder, micros, inbox.elapsed_us(), bytes),
                    MidiDecoder::default(),
                )
                .map_err(|e| e.to_string())
        })
    }

    // UI unit tests can visit Settings or restore a saved port. Never probe the host there.
    #[cfg(test)]
    fn scan_ports(live: &mut Option<Live<(), ()>>, wanted: Option<Arc<str>>) -> Report {
        reconcile(live, wanted, Vec::new(), |_, _| Ok(()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::backend::midi::MidiInputManager;
        use crate::shared::midi::wire::MidiEvent;

        #[test]
        fn missing_desired_port_reconnects_without_replaying_old_events() {
            let mut midi = MidiInputManager::new();
            midi.select(Some("Rig"));
            let mut live = None;
            let mut opens = 0;
            let mut scan = |midi: &mut MidiInputManager, devices: &[(&str, u32)]| {
                let entries = devices.iter().map(|&(name, id)| (name.to_owned(), id)).collect();
                let report = reconcile(&mut live, midi.wanted.clone(), entries, |_, _| {
                    opens += 1;
                    Ok(())
                });
                midi.apply(report);
            };
            scan(&mut midi, &[("Other", 1)]);
            assert_eq!(midi.port(), None);
            assert!(midi.error().is_some() && midi.scan_error().is_none());
            scan(&mut midi, &[("Rig", 2)]);
            assert_eq!(midi.port(), Some("Rig"));
            assert!(midi.error().is_none());
            let first = Arc::clone(&midi.inbox);
            let generation = midi.generation();
            scan(&mut midi, &[("Rig", 2)]);
            assert_eq!(generation, midi.generation(), "a routine scan preserves held controls");
            first.push(10, MidiEvent::Start);
            scan(&mut midi, &[]);
            first.push(11, MidiEvent::Clock); // Late callback from the removed device.
            assert!(midi.poll().is_empty());
            assert_ne!(generation, midi.generation());
            let disconnected = midi.generation();
            scan(&mut midi, &[("Rig", 3)]);
            first.push(12, MidiEvent::Stop);
            midi.inject_event(1, MidiEvent::Continue); // New capture clock origin.
            assert_ne!(disconnected, midi.generation());
            assert_eq!(midi.poll(), [(1, MidiEvent::Continue)]);
            assert_eq!(opens, 2);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn alsa_replug_keeps_profile_after_client_renumber_but_never_guesses_between_twins() {
            let wanted = Arc::<str>::from("Stage Board:Pedal In 24:0");
            let mut live = None;
            let mut scan = |names: &[&str]| {
                reconcile(&mut live, Some(wanted.clone()), names.iter().enumerate().map(|(i, &s)| (s.to_owned(), i)).collect(), |_, _| Ok(()))
            };
            let report = scan(&["Stage Board:Pedal In 31:0", "Stage Board:Pedal In 31:1"]);
            assert!(report.input.unwrap().is_some());
            assert!(report.ports.unwrap().iter().any(|p| p == wanted.as_ref()));
            assert!(scan(&["Stage Board:Pedal In 31:1"]).input.is_err());
            assert!(scan(&["Stage Board:Pedal In 25:0", "Stage Board:Pedal In 31:0"]).input.is_err());
            assert!(scan(&[&wanted, "Stage Board:Pedal In 31:0"]).input.unwrap().is_some());
        }

        #[test]
        fn superseded_scan_cannot_revive_a_reselected_device() {
            let mut midi = MidiInputManager::new();
            midi.select(Some("Rig"));
            let mut live = None;
            let mut scan = |wanted| reconcile(&mut live, wanted, vec![("Rig".into(), 1)], |_, _| Ok(()));
            let old_report = scan(midi.wanted.clone());
            let old = old_report.input.as_ref().unwrap().as_ref().unwrap().clone();
            let (reply, rx) = bounded(1);
            midi.io.pending = Some(rx);
            assert!(reply.try_send(old_report).is_ok()); // Ready, but not consumed by the UI yet.
            midi.disconnect();
            midi.select(Some("Rig"));
            assert_eq!(midi.port(), None);
            assert!(midi.poll().is_empty());
            midi.apply(scan(midi.wanted.clone()));
            assert!(!Arc::ptr_eq(&old, &midi.inbox));
            old.push(1000, MidiEvent::Start);
            assert!(midi.poll().is_empty());
        }

        #[test]
        fn idle_poll_never_scans_and_refresh_coalesces_or_throttles() {
            let mut midi = MidiInputManager::new();
            assert!(midi.poll().is_empty() && midi.io.worker.is_none());
            midi.refresh(None, false); // `scan_ports` is an empty device list in unit tests.
            let first = midi.io.pending.as_ref().unwrap().clone();
            midi.io.scan(None, true).unwrap();
            assert!(first.same_channel(midi.io.pending.as_ref().unwrap()), "only one outstanding scan");
            let report = first.recv_timeout(Duration::from_secs(5)).expect("fake device worker");
            assert!(report.ports.unwrap().is_empty());
            midi.io.forget_reply();
            midi.io.last_scan = Some(Instant::now());
            midi.refresh(None, false);
            assert!(midi.io.pending.is_none(), "routine frame during cooldown");
            midi.refresh(None, true);
            assert!(midi.io.pending.is_some(), "explicit refresh bypasses cooldown");
            midi.disconnect();
            assert!(midi.io.pending.is_none());
        }

        #[test]
        fn replacing_the_os_endpoint_retires_input_before_open_finishes() {
            let mut midi = MidiInputManager::new();
            midi.select(Some("Rig"));
            let mut live = None;
            midi.apply(reconcile(&mut live, midi.wanted.clone(), vec![("Rig".into(), 1)], |_, _| Ok(())));
            let old = Arc::clone(&midi.inbox);
            let generation = midi.generation();
            old.push(17, MidiEvent::Start);
            let report = reconcile(&mut live, midi.wanted.clone(), vec![("Rig".into(), 2)], |_, _| {
                // The worker hasn't sent its new snapshot; the UI can already detect the drop.
                assert!(midi.poll().is_empty() && midi.port().is_none());
                assert_ne!(midi.generation(), generation);
                Ok(())
            });
            midi.apply(report);
            old.push(19, MidiEvent::Stop);
            assert!(midi.poll().is_empty());
            assert_eq!(midi.port(), Some("Rig"));
        }

        #[test]
        fn scan_and_open_errors_are_distinct_and_retryable() {
            let mut midi = MidiInputManager::new();
            midi.select(Some("Rig"));
            let mut live: Option<Live<u8, ()>> = None;
            let list = || vec![("Rig".into(), 1)];
            midi.apply(reconcile(&mut live, midi.wanted.clone(), list(), |_, _| Err("busy".into())));
            assert_eq!(midi.error(), Some("busy"));
            assert_eq!(midi.ports(), &["Rig"]);
            assert!(midi.scan_error().is_none());
            midi.apply(Report::failed("no MIDI service".into()));
            assert_eq!(midi.scan_error(), Some("no MIDI service"));
            assert!(midi.ports().is_empty() && midi.error().is_none());
            midi.apply(reconcile(&mut live, midi.wanted.clone(), list(), |_, _| Ok(())));
            assert_eq!(midi.port(), Some("Rig"));
            assert!(midi.error().is_none() && midi.scan_error().is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_active_sensing_times_out_once_and_regular_traffic_keeps_it_alive() {
        use crate::shared::midi::wire::MidiDecoder;
        let mut midi = MidiInputManager::new();
        let mut d = MidiDecoder::default();
        let g = midi.generation();
        let start = 90_000_000; // synthetic connection age, independent of the device clock
        midi.inbox.packet(&mut d, 0, start, &[0xfe]);
        midi.inbox.packet(&mut d, 1, start + 290_000, &[0xd2, 11]); // ignored pressure is still activity
        midi.inbox.packet(&mut d, 2, start + 530_000, &[0xf0, 1, 2, 0xf7]); // so is SysEx
        midi.inbox.packet(&mut d, 3, start + 810_000, &[0xb2, 7, 0xfe, 127]);
        assert_eq!(midi.poll(), [(3, MidiEvent::Input(MidiTrigger::ControlChange { channel: 2, controller: 7 }, 127))]);
        assert_eq!(midi.generation(), g);
        midi.inbox.packet(&mut d, 4, start + 1_000_000, &[]); // an empty callback isn't a heartbeat
        midi.inbox.expire_sense(start + 1_109_999);
        assert!(!midi.active_sense_lost());
        midi.inbox.expire_sense(start + 1_110_000);
        assert!(midi.poll().is_empty() && midi.active_sense_lost());
        let lost = midi.generation();
        assert_ne!(lost, g);
        midi.inbox.expire_sense(start + 5_000_000);
        assert!(midi.poll().is_empty());
        assert_eq!(midi.generation(), lost, "one release, not one per frame");
        midi.inbox.packet(&mut d, 5, start + 6_000_000, &[7, 127]); // stale running status must not survive
        assert!(midi.poll().is_empty() && !midi.active_sense_lost());
        midi.inbox.packet(&mut d, 6, start + 6_500_000, &[0xc2, 3]);
        assert_eq!(midi.poll(), [(6, MidiEvent::Input(MidiTrigger::ProgramChange { channel: 2 }, 3))]);
        midi.inbox.expire_sense(start + 20_000_000);
        assert!(!midi.active_sense_lost(), "first ordinary packet after timeout disarms sensing until the next FE");
    }

    #[test]
    fn midi_active_sensing_gap_while_ui_sleeps_discards_stale_press_before_new_performance() {
        use crate::shared::midi::wire::MidiDecoder;
        let mut midi = MidiInputManager::new();
        let g = midi.generation();
        let mut d = MidiDecoder::default();
        midi.inbox.packet(&mut d, 0, 1_000_000, &[0xfe, 0x90, 60, 127]);
        // No UI polls in between. The callback recognizes the gap before enqueuing the new PC.
        midi.inbox.packet(&mut d, 999, 1_400_000, &[0xfe, 0xc1, 7]);
        assert_eq!(midi.poll(), [(999, MidiEvent::Input(MidiTrigger::ProgramChange { channel: 1 }, 7))]);
        assert_ne!(g, midi.generation());
        assert!(!midi.active_sense_lost());
        midi.inbox.expire_sense(1_700_000);
        assert!(midi.active_sense_lost(), "new FE arms a new supervision window");
    }

    #[test]
    fn injected_messages_keep_capture_time_and_poll_once() {
        let mut midi = MidiInputManager::new();
        midi.inject_event(91, MidiEvent::Start);
        midi.inject_event(91, MidiEvent::Clock);
        midi.inject_event(104, MidiEvent::Stop);
        assert_eq!(midi.poll(), [(91, MidiEvent::Start), (91, MidiEvent::Clock), (104, MidiEvent::Stop)]);
        let pc = MidiTrigger::ProgramChange { channel: 0 };
        midi.inject(pc, 3);
        assert_eq!(midi.poll()[0].1, MidiEvent::Input(pc, 3));
        assert!(midi.poll().is_empty() && midi.port().is_none());
    }

    #[test]
    fn disconnect_discards_queued_and_late_events() {
        let mut midi = MidiInputManager::new();
        let old = Arc::clone(&midi.inbox);
        let generation = midi.generation();
        old.push(10, MidiEvent::Start);
        midi.disconnect();
        old.push(12, MidiEvent::Stop);
        assert!(midi.poll().is_empty());
        assert_ne!(generation, midi.generation());
        assert!(midi.port().is_none() && midi.error().is_none());
    }

    #[test]
    fn overflow_invalidates_held_state_and_discards_orphaned_presses() {
        let mut midi = MidiInputManager::new();
        let note = MidiTrigger::Note { channel: 0, note: 60 };
        midi.inject_event(0, MidiEvent::Input(note, 127));
        assert_eq!(midi.poll(), [(0, MidiEvent::Input(note, 127))]); // Already held by the UI.
        let generation = midi.generation();
        for i in 0..QUEUE_CAPACITY {
            midi.inject_event(i as u64, MidiEvent::Input(note, 127));
        }
        midi.inject(note, 0); // No room for the release.
        assert!(midi.poll().is_empty());
        let recovered = midi.generation();
        assert_ne!(generation, recovered, "release held state before dispatching again");
        midi.inject_event(2000, MidiEvent::Clock);
        assert_eq!(midi.poll(), [(2000, MidiEvent::Clock)]);
        assert_eq!(midi.generation(), recovered);
    }
}
