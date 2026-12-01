//! A dedicated dry input for expressive practice. The UI allocates the
//! bounded queue on first use. The output thread never allocates, blocks,
//! writes a packet, or even touches the queue unless practice requests it.

use crossbeam::channel::{Receiver, Sender, bounded};
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};

const PACKET: usize = 256;
// At 48 kHz: at least one second even with the smallest 32-frame callback.
const QUEUE: usize = 1500;

#[derive(Debug)]
struct Block {
    epoch: usize,
    len: usize,
    samples: [i16; PACKET],
}

#[derive(Debug, Default)]
pub(crate) struct PracticeInput {
    /// Odd epochs are active. Packets from a previous run never enter a new score.
    epoch: AtomicUsize,
    dropped: AtomicUsize,
    queue: OnceLock<(Sender<Block>, Receiver<Block>)>,
}

impl PracticeInput {
    /// Called on the UI thread. Ordinary practice never allocates the extra tap.
    pub(crate) fn request(&self, on: bool) {
        let current = self.epoch.load(Ordering::Relaxed);
        if (current % 2 == 1) != on {
            if on {
                self.queue.get_or_init(|| bounded(QUEUE));
            }
            self.epoch.store(current.wrapping_add(1), Ordering::Release);
        }
    }

    /// Output thread, after input gain but before processing the pedalboard.
    pub(crate) fn publish(&self, input: &[i16]) {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch % 2 == 0 {
            return;
        }
        let Some((tx, _)) = self.queue.get() else {
            return;
        };
        for packet in input.chunks(PACKET) {
            let mut block = Block {
                epoch,
                len: packet.len(),
                samples: [0; PACKET],
            };
            block.samples[..packet.len()].copy_from_slice(packet);
            if tx.try_send(block).is_err() {
                self.dropped.store(epoch, Ordering::Release);
                break;
            }
        }
    }

    /// UI thread. On overrun, discard the discontinuous interval; joining
    /// both sides of a gap would invent a glide or misplace the next attack.
    /// `gap` asks practice to re-anchor, not to grade missing transport data.
    pub(crate) fn drain(&self, out: &mut Vec<f32>) -> bool {
        out.clear();
        let Some((_, rx)) = self.queue.get() else {
            return false;
        };
        let epoch = self.epoch.load(Ordering::Acquire);
        for block in rx.try_iter() {
            if block.epoch == epoch {
                out.extend(
                    block.samples[..block.len]
                        .iter()
                        .map(|&s| f32::from(s) / f32::from(i16::MAX)),
                );
            }
        }
        let gap = epoch % 2 == 1 && self.dropped.swap(0, Ordering::AcqRel) == epoch;
        if gap {
            out.clear();
        }
        gap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn practice_input_respects_run_boundaries_and_uneven_callbacks() {
        let tap = PracticeInput::default();
        tap.publish(&[777; 100]); // off
        assert!(tap.queue.get().is_none());
        tap.request(true);
        tap.publish(&[300; 31]); // this run is abandoned without draining
        tap.request(false);
        tap.request(true);
        tap.publish(&[-123; 33]);
        tap.request(true); // another UI frame, not a new run
        tap.publish(&[456; 515]);
        let mut pcm = Vec::new();
        assert!(!tap.drain(&mut pcm));
        assert_eq!(pcm.len(), 548);
        assert!(pcm[..33].iter().all(|&x| x == -123.0 / 32767.0));
        assert!(pcm[33..].iter().all(|&x| x == 456.0 / 32767.0));
        tap.request(false);
        tap.publish(&[600; 17]);
        assert!(!tap.drain(&mut pcm) && pcm.is_empty());
    }

    #[test]
    fn practice_input_overrun_requests_a_fresh_anchor_then_recovers() {
        let tap = PracticeInput::default();
        tap.request(true);
        for _ in 0..=QUEUE {
            tap.publish(&[11; 32]);
        }
        let mut pcm = Vec::new();
        assert!(tap.drain(&mut pcm) && pcm.is_empty());
        tap.publish(&[22; 64]);
        assert!(!tap.drain(&mut pcm));
        assert_eq!(pcm, vec![22.0 / 32767.0; 64]);
    }
}
