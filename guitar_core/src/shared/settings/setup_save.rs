//! Coalesce settings edits made in one setup frame, including those made by
//! reused device/preset/calibration controls. Their usual `save_settings` calls
//! become one ordered write on a worker. Other pages keep synchronous saves.

// One writer for every save: the integrated SettingsFile (atomic, never clobbers a file it could not load).
use super::{AppSettings, save_settings_checked as write_settings};
use std::{
    cell::Cell,
    io,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

thread_local! { static FRAME: Cell<Option<bool>> = const { Cell::new(None) }; }

/// Called by save_settings. Never defers other threads' writes.
pub(super) fn captured() -> bool {
    FRAME.with(|frame| {
        if frame.get().is_none() {
            return false;
        }
        frame.set(Some(true));
        true
    })
}

pub(crate) fn capture(draw: impl FnOnce()) -> bool {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            FRAME.with(|f| f.set(self.0));
        }
    }
    let _reset = Reset(FRAME.with(|f| f.replace(Some(false))));
    draw();
    FRAME.with(|f| f.get() == Some(true))
}

static NEXT: AtomicU64 = AtomicU64::new(1);
fn ticket() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct WriteOrder(Mutex<u64>);
impl WriteOrder {
    fn save(&self, id: u64, write: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut latest = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // A late worker must never undo a subsequent normal-page or on-exit save,
        // or race it for the same temporary JSON path. No wizard frame takes this lock.
        if id <= *latest {
            return Ok(());
        }
        *latest = id;
        write()
    }
}

static ORDER: WriteOrder = WriteOrder(Mutex::new(0));
pub(super) fn save_now(settings: &AppSettings) -> io::Result<()> {
    ORDER.save(ticket(), || write_settings(settings))
}

struct Worker {
    send: mpsc::Sender<(u64, AppSettings)>,
    results: mpsc::Receiver<(u64, io::Result<()>)>,
}

#[derive(Default)]
pub(crate) struct SetupWriter {
    worker: Option<Worker>,
    latest: u64,
}

impl SetupWriter {
    pub fn queue(&mut self, settings: &AppSettings) {
        let worker = self.worker.get_or_insert_with(|| {
            let (send, jobs) = mpsc::channel::<(u64, AppSettings)>();
            let (reply, results) = mpsc::channel();
            // If the OS cannot start the thread, poll observes a disconnected
            // worker and reports it rather than panicking on the UI thread.
            let _ = std::thread::Builder::new().name("setup-save".into()).spawn(move || {
                while let Ok(job) = jobs.recv() {
                    // Only the newest whole settings snapshot is meaningful.
                    let (id, settings) = jobs.try_iter().last().unwrap_or(job);
                    let result = ORDER.save(id, || write_settings(&settings));
                    if reply.send((id, result)).is_err() {
                        break;
                    }
                }
            });
            Worker { send, results }
        });
        self.latest = ticket();
        let _ = worker.send.send((self.latest, settings.clone()));
    }

    pub fn poll(&mut self) -> Option<io::Result<()>> {
        let results = &self.worker.as_ref()?.results;
        let mut newest = None;
        loop {
            match results.try_recv() {
                Ok((id, result)) if id == self.latest => newest = Some(result),
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => return newest,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    return Some(Err(io::Error::other(crate::shared::i18n::tr(
                        "Settings writer stopped",
                        "A gravação dos ajustes parou",
                    ))));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_collects_reused_controls_saves_once_per_frame() {
        assert!(!captured());
        assert!(!capture(|| {}));
        assert!(capture(|| {
            for _ in 0..3 {
                super::super::save_settings(&AppSettings::default());
            }
        }));
        assert!(!captured());
    }

    #[test]
    fn onboarding_late_worker_cannot_undo_newer_settings_or_exit_save() {
        let order = WriteOrder::default();
        let mut written = Vec::new();
        for id in [1, 3, 2, 5, 4] {
            order
                .save(id, || {
                    written.push(id);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(written, [1, 3, 5]);
        assert!(order.save(7, || Err(io::Error::other("disk unavailable"))).is_err());
        order
            .save(6, || panic!("do not resurrect stale state after a newer failed save"))
            .unwrap();
    }
}
