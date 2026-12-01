//! Prepare boxes and delay storage away from the device callback. There is
//! at most one job in flight; subsequent edits remain on the existing UI
//! channel, in order. The player hears the old board until the new one is ready.

use super::{Pedal, PedalChain, PedalInstance};
use crossbeam::channel::{Receiver, Sender, bounded};
use std::{io, mem, thread};

type Board = Vec<PedalInstance>;

/// Existing slots get an in-place update when possible (including a looper
/// holding a recording). Build a fallback only for *changed* slots, never
/// reload an unrelated cabinet or NAM just because another knob moved.
pub(super) enum Prepared {
    Whole(PedalChain),
    Slots {
        next: Board,
        replacements: Vec<(usize, Box<dyn Pedal>)>,
    },
}

impl Prepared {
    pub(super) fn new(previous: Board, next: Board, live_loopers: bool) -> Self {
        // A pedal inserted, removed or moved changes a slot's kind: rebuild, and
        // let `install` carry stateful boxes (loopers, cabinets, NAM) across.
        if previous.len() != next.len()
            || previous.iter().zip(&next).any(|(a, b)| mem::discriminant(&a.description) != mem::discriminant(&b.description))
        {
            return Self::Whole(PedalChain::build(next, live_loopers));
        }
        let replacements = previous
            .iter()
            .zip(&next)
            .enumerate()
            .filter(|(_, (a, b))| super::slot_changed(&a.description, &b.description))
            .map(|(i, (_, b))| (i, PedalChain::build_pedal(b.description.clone(), live_loopers)))
            .collect();
        Self::Slots { next, replacements }
    }

    /// Leaves all displaced boxes in `self` so the worker can reclaim them.
    pub(super) fn install(&mut self, live: &mut PedalChain) {
        match self {
            Self::Whole(board) => {
                // Inserting, removing or moving a pedal rebuilds the board, but
                // file-backed effects (same cabinet IR / NAM model) and loopers
                // (when their count is unchanged) keep their state: move the old
                // boxes over. Only boxes are swapped, so nothing allocates here.
                let looper = mem::discriminant(&super::PedalDescription::Looper(Default::default()));
                // Count the live boxes: the caller may already have taken `live.description`.
                let keep_loops = live.pedals.iter().filter(|p| p.kind == looper).count()
                    == board.description.iter().filter(|p| mem::discriminant(&p.description) == looper).count();
                for (i, instance) in board.description.iter().enumerate() {
                    let kind = mem::discriminant(&instance.description);
                    let file_backed = matches!(instance.description, super::PedalDescription::Cabinet(_) | super::PedalDescription::Nam(_));
                    if !(file_backed || (kind == looper && keep_loops)) {
                        continue;
                    }
                    // Each old box is used at most once: after the swap its slot holds a fresh pedal.
                    if let Some(old) = live.pedals.iter_mut().find_map(|old| (old.kind == kind && old.pedal.update_in_place(&instance.description)).then_some(old)) {
                        mem::swap(&mut old.pedal, &mut board.pedals[i].pedal);
                        old.kind = mem::discriminant(&super::PedalDescription::Eq(Default::default()));
                    }
                }
                mem::swap(live, board)
            }
            Self::Slots { next, replacements } => {
                for (i, fresh) in replacements {
                    let slot = &mut live.pedals[*i];
                    let d = &next[*i].description;
                    let kind = mem::discriminant(d);
                    if kind != slot.kind || !slot.pedal.update_in_place(d) {
                        slot.kind = kind;
                        mem::swap(&mut slot.pedal, fresh);
                    }
                }
                live.set_enabled(next);
                mem::swap(&mut live.description, next);
            }
        }
    }
}

enum Job {
    Build(Board, Board),
    Recycle(Board),
}

pub(crate) struct LiveBoardUpdates {
    submit: Sender<Job>,
    ready: Receiver<Prepared>,
    retire: Sender<Prepared>,
    pending: bool,
}

impl LiveBoardUpdates {
    pub(crate) fn new() -> io::Result<Self> {
        let (submit, jobs) = bounded::<Job>(8);
        let (result, ready) = bounded(1);
        let (retire, garbage) = bounded::<Prepared>(1);
        // Dropping the stream disconnects all three channels. In particular
        // the worker does not hold a clone of the UI receiver that could eat
        // updates intended for a replacement device stream.
        thread::Builder::new()
            .name("pedal-board".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    match job {
                        Job::Recycle(old) => drop(old),
                        Job::Build(old, next) => {
                            // Only the live mono output stream owns this worker.
                            if result.send(Prepared::new(old, next, true)).is_err()
                                || garbage.recv().is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            submit,
            ready,
            retire,
            pending: false,
        })
    }

    pub(crate) fn apply_pending(&mut self, live: &mut PedalChain, ui: &Receiver<Board>) {
        if self.pending {
            let Ok(mut finished) = self.ready.try_recv() else {
                return;
            };
            finished.install(live);
            // Capacity one, and the worker takes the retired job before it
            // can produce another. No destructor for an old delay/model here.
            let _ = self.retire.try_send(finished);
            self.pending = false;
        }
        // We are the only producer of jobs. Reserve room *before* taking a
        // UI message: neither a discarded Vec nor a dropped pedal should
        // run a heap destructor on the device thread under backpressure.
        while !self.submit.is_full()
            && let Ok(next) = ui.try_recv()
        {
            match live.try_controls(next) {
                Ok(old) => {
                    let _ = self.submit.try_send(Job::Recycle(old));
                }
                Err(next) => {
                    // The worker owns the old description, not the sounding DSP.
                    let job = Job::Build(mem::take(&mut live.description), next);
                    match self.submit.try_send(job) {
                        Ok(()) => self.pending = true,
                        Err(e) => {
                            if let Job::Build(old, _) = e.into_inner() {
                                live.description = old;
                            }
                        }
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::pedals::{
        DelayParams, LooperCommand, LooperParams, PedalDescription, TapeEchoParams,
    };
    use std::time::{Duration, Instant};

    fn loop_slot(command: LooperCommand) -> PedalInstance {
        PedalDescription::Looper(LooperParams {
            command,
            max_loop_seconds: 1.0,
            ..Default::default()
        })
        .into()
    }
    fn echo(wet: bool) -> PedalInstance {
        PedalDescription::TapeEcho(TapeEchoParams {
            time_ms: 35.0,
            wow: 0.0,
            feedback: 0.0,
            drive: 0.0,
            mix: if wet { 1.0 } else { 0.0 },
        })
        .into()
    }

    fn finish(loader: &mut LiveBoardUpdates, live: &mut PedalChain, rx: &Receiver<Board>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while loader.pending {
            assert!(Instant::now() < deadline, "board preparation timed out");
            loader.apply_pending(live, rx);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn old_board_plays_until_swap_and_reinstall_starts_with_empty_tape() {
        let mut live = PedalChain::new();
        let (tx, rx) = bounded(1);
        let mut loader = LiveBoardUpdates::new().unwrap();
        tx.send(vec![echo(true)]).unwrap();
        loader.apply_pending(&mut live, &rx);
        assert!(loader.pending);
        assert_eq!(
            live.process_sample(1234),
            1234,
            "old board should still play"
        );
        finish(&mut loader, &mut live, &rx);
        assert_eq!(
            live.process_sample(12000),
            0,
            "impulse recorded, not yet repeated"
        );
        for next in [vec![], vec![echo(true)]] {
            tx.send(next).unwrap();
            loader.apply_pending(&mut live, &rx);
            finish(&mut loader, &mut live, &rx);
        }
        for _ in 0..4000 {
            assert_eq!(live.process_sample(0), 0);
        }
    }

    #[test]
    fn replacing_a_slot_keeps_the_looper_and_orders_subsequent_controls() {
        let mut live = PedalChain::from_description(vec![
            loop_slot(LooperCommand::Record),
            PedalDescription::Delay(DelayParams {
                mix: 0.0,
                ..Default::default()
            })
            .into(),
        ]);
        for x in [111, 222, 333] {
            live.process_sample(x);
        }
        let (tx, rx) = bounded(4);
        let mut loader = LiveBoardUpdates::new().unwrap();
        let board = vec![loop_slot(LooperCommand::Play), echo(false)];
        tx.send(board.clone()).unwrap();
        let mut bypassed = board;
        bypassed[1].enabled = false;
        tx.send(bypassed.clone()).unwrap();
        loader.apply_pending(&mut live, &rx);
        assert!(loader.pending && rx.len() == 1);
        finish(&mut loader, &mut live, &rx);
        assert_eq!(live.description, bypassed);
        assert_eq!([0; 3].map(|x| live.process_sample(x)), [111, 222, 333]);
    }

    #[test]
    fn replaced_pedal_storage_is_freed_on_the_builder() {
        struct WatchDrop(Sender<bool>);
        impl Pedal for WatchDrop {
            fn apply_effect(&mut self, input: i16) -> i16 {
                input
            }
        }
        impl Drop for WatchDrop {
            fn drop(&mut self) {
                let _ = self
                    .0
                    .try_send(thread::current().name() == Some("pedal-board"));
            }
        }
        let (dropped, observed) = bounded(1);
        let mut live = PedalChain::from_description(vec![echo(false)]);
        live.pedals[0].pedal = Box::new(WatchDrop(dropped));
        let mut loader = LiveBoardUpdates::new().unwrap();
        let (tx, rx) = bounded(1);
        tx.send(vec![]).unwrap();
        loader.apply_pending(&mut live, &rx);
        finish(&mut loader, &mut live, &rx);
        assert!(observed.recv_timeout(Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn palette_knob_keeps_an_unrelated_legacy_delay_tail_without_a_build() {
        let delay = PedalDescription::Delay(DelayParams {
            delay_ms: 10.0,
            feedback: 0.0,
            gain: 1.0,
            mix: 1.0,
            taps: 1,
            damping: 0.5,
        });
        let mut live = PedalChain::from_description(vec![echo(false), delay.clone().into()]);
        assert_eq!(live.process_sample(12000), 0);
        for _ in 0..239 {
            live.process_sample(0);
        }
        assert!(live.try_controls(vec![echo(true), delay.into()]).is_ok());
        for _ in 240..480 {
            live.process_sample(0);
        }
        assert_eq!(live.process_sample(0), 12000);
    }
}
