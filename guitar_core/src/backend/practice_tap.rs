//! Paired dry mic / tab playback on the output-frame clock. One output
//! renderer produces; the UI thread alone arms, disarms and drains the tap.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crossbeam::channel::{Receiver, Sender, bounded};

const BLOCK_FRAMES: usize = 128;
// About 680 ms at 48 kHz with full blocks, 170 ms with 32-frame callbacks.
const QUEUE_BLOCKS: usize = 256;

struct Block {
    generation: u64,
    len: usize,
    dry: [i16; BLOCK_FRAMES],
    song: [f32; BLOCK_FRAMES],
    volume: f32,
}

#[derive(Default)]
pub(crate) struct PracticeTap {
    queue: OnceLock<(Sender<Block>, Receiver<Block>)>,
    // Odd = armed. A toggle changes parity; a gap invalidates blocks without
    // disarming. In-flight callbacks can never relabel an old block as new.
    generation: AtomicU64,
    last_drain: AtomicU64,
}

impl PracticeTap {
    /// UI thread: idempotent, including before the first arm (no queue yet).
    pub(crate) fn set_enabled(&self, enabled: bool) {
        let armed = self.generation.load(Ordering::Acquire) & 1 != 0;
        if enabled == armed {
            return;
        }
        if enabled {
            self.queue.get_or_init(|| bounded(QUEUE_BLOCKS));
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        if !enabled && let Some((_, rx)) = self.queue.get() {
            // A send racing this flush still carries the old generation.
            rx.try_iter().take(QUEUE_BLOCKS).for_each(drop);
        }
    }

    /// A replacement output stream has a new sample clock, even at the same rate.
    pub(super) fn stream_changed(&self) {
        self.generation.fetch_add(2, Ordering::AcqRel);
    }

    /// Snapshot the take *before* rendering this callback's song or mic.
    pub(super) fn begin_callback(&self) -> CallbackTap<'_> {
        CallbackTap {
            tap: self,
            generation: self.generation.load(Ordering::Acquire),
        }
    }

    /// UI thread: replace both vectors with equal-length, contiguous samples
    /// in -1..=1. `true` means reset history *before* consuming them (even
    /// if empty): first drain after arming, a stream rebuild, or overflow.
    /// Disabled drains clear the vectors and return `false`.
    #[must_use = "reset practice history on a discontinuity"]
    pub(crate) fn drain(&self, mic: &mut Vec<f32>, reference: &mut Vec<f32>) -> bool {
        mic.clear();
        reference.clear();
        let generation = self.generation.load(Ordering::Acquire);
        if generation & 1 == 0 {
            return false;
        }
        if let Some((_, rx)) = self.queue.get() {
            for block in rx.try_iter().take(QUEUE_BLOCKS) {
                if block.generation == generation {
                    mic.extend(
                        block.dry[..block.len]
                            .iter()
                            .map(|&s| (s as f32 / i16::MAX as f32).max(-1.0)),
                    );
                    reference.extend(
                        block.song[..block.len]
                            .iter()
                            .map(|s| (s * block.volume).clamp(-1.0, 1.0)),
                    );
                }
            }
        }
        let now = self.generation.load(Ordering::Acquire);
        if now != generation {
            // A gap during this drain: don't return a stale partial batch.
            mic.clear();
            reference.clear();
        }
        self.last_drain.swap(now, Ordering::Relaxed) != now
    }
}

pub(super) struct CallbackTap<'a> {
    tap: &'a PracticeTap,
    generation: u64,
}

impl<'a> CallbackTap<'a> {
    /// Bind the exact song slice and master/mute snapshot used by the speaker
    /// mixer. The renderer calls this once per gained block, before the pedals.
    #[cfg(test)]
    pub(super) fn pair_with(self, song: &'a [f32], volume: f32) -> impl Fn(usize, &[i16]) + 'a {
        move |start, dry| {
            if self.generation & 1 == 0 {
                return;
            }
            let Some((tx, _)) = self.tap.queue.get() else {
                return;
            };
            let song = &song[start..start + dry.len()];
            for (dry, song) in dry.chunks(BLOCK_FRAMES).zip(song.chunks(BLOCK_FRAMES)) {
                if self.tap.generation.load(Ordering::Acquire) != self.generation {
                    return;
                }
                let len = dry.len();
                let mut block = Block {
                    generation: self.generation,
                    len,
                    dry: [0; BLOCK_FRAMES],
                    song: [0.0; BLOCK_FRAMES],
                    volume,
                };
                block.dry[..len].copy_from_slice(dry);
                block.song[..len].copy_from_slice(song);
                if tx.try_send(block).is_err() {
                    // The unread backlog predates a hole. Invalidate it, but
                    // never invalidate a newer take on behalf of this one.
                    let _ = self.tap.generation.compare_exchange(
                        self.generation,
                        self.generation.wrapping_add(2),
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    );
                    return;
                }
            }
        }
    }
}

/// Frame-by-frame form of [`CallbackTap::pair_with`] for a mixer that renders
/// the song in pieces: the same 128-frame blocks, generation and overflow rules.
pub(super) struct FrameSink<'a> {
    tap: CallbackTap<'a>,
    block: Block,
    live: bool,
}

impl<'a> CallbackTap<'a> {
    pub(super) fn frames(self, volume: f32) -> FrameSink<'a> {
        let live = self.generation & 1 != 0 && self.tap.queue.get().is_some();
        FrameSink { tap: self, block: Block { generation: 0, len: 0, dry: [0; BLOCK_FRAMES], song: [0.0; BLOCK_FRAMES], volume }, live }
    }
}

impl FrameSink<'_> {
    #[inline]
    pub(super) fn push(&mut self, dry: i16, song: f32) {
        if !self.live {
            return;
        }
        let i = self.block.len;
        self.block.dry[i] = dry;
        self.block.song[i] = song;
        self.block.len += 1;
        if self.block.len == BLOCK_FRAMES {
            self.flush();
        }
    }

    pub(super) fn finish(mut self) {
        if self.live && self.block.len > 0 {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let generation = self.tap.generation;
        let Some((tx, _)) = self.tap.tap.queue.get() else { self.live = false; return };
        if self.tap.tap.generation.load(Ordering::Acquire) != generation {
            self.live = false;
            return;
        }
        let block = Block { generation, len: self.block.len, dry: self.block.dry, song: self.block.song, volume: self.block.volume };
        self.block.len = 0;
        if tx.try_send(block).is_err() {
            // The unread backlog predates a hole. Invalidate it, but never a newer take.
            let _ = self.tap.tap.generation.compare_exchange(generation, generation.wrapping_add(2), Ordering::AcqRel, Ordering::Relaxed);
            self.live = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_is_lazy_and_a_disabled_callback_cannot_join_a_take() {
        let tap = PracticeTap::default();
        let inactive = tap.begin_callback().pair_with(&[0.5], 1.0);
        tap.set_enabled(false);
        inactive(0, &[10]);
        let (mut mic, mut reference) = (vec![1.0], vec![1.0]);
        assert!(!tap.drain(&mut mic, &mut reference));
        assert!(mic.is_empty() && reference.is_empty() && tap.queue.get().is_none());

        tap.set_enabled(true);
        inactive(0, &[20]);
        assert!(tap.drain(&mut mic, &mut reference));
        assert!(mic.is_empty() && reference.is_empty());
    }

    #[test]
    fn partial_blocks_stay_paired_and_repeated_enable_keeps_the_queue() {
        let tap = PracticeTap::default();
        tap.set_enabled(true);
        let mut dry: Vec<_> = (0..2 * BLOCK_FRAMES + 7).map(|i| i as i16 - 100).collect();
        dry[..2].copy_from_slice(&[i16::MIN, i16::MAX]);
        let song: Vec<_> = (0..dry.len())
            .map(|i| ((i % 37) as f32 - 18.0) / 24.0)
            .collect();
        let write = tap.begin_callback().pair_with(&song, 2.0);
        write(0, &dry[..3]);
        tap.set_enabled(true);
        write(3, &dry[3..]);
        assert_eq!(
            tap.queue.get().unwrap().1.len(),
            4,
            "one message per chunk, not per sample"
        );
        let (mut mic, mut reference) = (Vec::new(), Vec::new());
        assert!(tap.drain(&mut mic, &mut reference));
        assert_eq!(
            mic,
            dry.iter()
                .map(|&s| (s as f32 / 32767.0).max(-1.0))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            reference,
            song.iter()
                .map(|s| (s * 2.0).clamp(-1.0, 1.0))
                .collect::<Vec<_>>()
        );
        assert!(!tap.drain(&mut mic, &mut reference));
        assert!(mic.is_empty() && reference.is_empty());
    }

    #[test]
    fn overflow_invalidates_the_backlog_even_without_a_following_send() {
        let tap = PracticeTap::default();
        tap.set_enabled(true);
        let (mut mic, mut reference) = (Vec::new(), Vec::new());
        assert!(tap.drain(&mut mic, &mut reference));
        let write = tap.begin_callback().pair_with(&[0.5], 1.0);
        for _ in 0..=QUEUE_BLOCKS {
            write(0, &[11]);
        }
        assert_eq!(tap.queue.get().unwrap().1.len(), QUEUE_BLOCKS);
        assert!(tap.drain(&mut mic, &mut reference));
        assert!(mic.is_empty() && reference.is_empty());

        write(0, &[12]); // stale callback, even though there's room now
        tap.begin_callback().pair_with(&[0.25], 1.0)(0, &[13]);
        assert!(!tap.drain(&mut mic, &mut reference));
        assert_eq!(mic, [13.0 / 32767.0]);
        assert_eq!(reference, [0.25]);
    }

    #[test]
    fn disarm_flushes_and_rearm_rejects_late_blocks_from_the_old_take() {
        let tap = PracticeTap::default();
        tap.set_enabled(true);
        let old = tap.begin_callback().pair_with(&[0.5], 1.0);
        old(0, &[1]);
        let (tx, rx) = tap.queue.get().unwrap();
        let late = rx.try_recv().unwrap();
        old(0, &[2]);
        tap.set_enabled(false);
        assert!(rx.is_empty());
        tap.set_enabled(true);
        // Model a producer preempted after checking its generation but
        // before try_send. The consumer independently checks the stamp.
        assert!(tx.try_send(late).is_ok());
        old(0, &[3]);
        tap.begin_callback().pair_with(&[-0.75], 0.5)(0, &[4]);
        let (mut mic, mut reference) = (Vec::new(), Vec::new());
        assert!(tap.drain(&mut mic, &mut reference));
        assert_eq!(mic, [4.0 / 32767.0]);
        assert_eq!(reference, [-0.375]);
    }

    #[test]
    fn offline_output_pairs_dry_mic_with_the_song_actually_sent_to_speakers() {
        use crate::backend::audio_file::DecodedAudio;
        use crate::backend::capture::{AudioSetup, OfflineOutput};
        use crate::backend::controls::RecordSource;
        use crate::backend::pedals::pedal::PedalChain;
        use crate::shared::config::GLOBAL_CONFIG;
        use crate::shared::pedals::{AmpParams, PedalDescription, PedalInstance};
        use crate::shared::tab::timeline::{SyncMap, Timeline};
        use std::sync::Arc;

        const N: usize = BLOCK_FRAMES + 9; // also exercises a short final message
        let (audio_tx, audio_rx) = bounded::<i16>(N);
        let setup = AudioSetup::without_audio(audio_tx);
        let pedals = vec![PedalInstance::new(PedalDescription::Amp(AmpParams {
            gain: 3.0,
            ..Default::default()
        }))];
        let mut expected_chain = PedalChain::from_description(pedals.clone());
        let mut output = OfflineOutput::new(&setup, pedals.clone());
        let player = &setup.song_player;
        let tap = &player.practice_tap;
        let backing = Arc::new(DecodedAudio {
            samples: (0..4 * N)
                .map(|i| (i as f32 % 23.0 - 11.0) / 32.0)
                .collect(),
            sample_rate: GLOBAL_CONFIG.sample_rate as u32,
        });
        player.set_song(
            Arc::new(Timeline {
                duration_secs: 2.0,
                ..Default::default()
            }),
            vec![],
            0,
        );
        player.set_backing(Some(backing.clone()), SyncMap::default());
        player.set_gains(0.0, 0.5);
        player.play();
        setup.controls.set_input_gain(2.0);
        setup.controls.set_record_source(Some(RecordSource::Mix));
        let raw: Vec<i16> = (0..N).map(|i| (i as i16 % 13 - 6) * 150).collect();
        let dry: Vec<_> = raw.iter().map(|&s| s * 2).collect();
        let (mut mic, mut reference) = (Vec::new(), Vec::new());

        // Disabled baseline, wet visualizer, mute, then the same tap on a
        // rebuilt renderer with the dry visualizer. Song keeps advancing.
        for (pass, volume) in [0.25, 0.75, 0.75, 0.5].into_iter().enumerate() {
            if pass == 3 {
                output = OfflineOutput::new(&setup, pedals.clone());
                expected_chain = PedalChain::from_description(pedals.clone());
            }
            tap.set_enabled(pass != 0);
            setup.controls.set_analysis_dry(pass == 3);
            setup.controls.set_output_volume(volume);
            setup.controls.set_muted(pass == 2);
            for &s in &raw {
                setup.input_tx.try_send(s).unwrap();
            }
            let out = output.render(N);
            let gap = tap.drain(&mut mic, &mut reference);
            assert_eq!(gap, pass == 1 || pass == 3);
            assert_eq!(mic.len(), if pass == 0 { 0 } else { N });
            assert_eq!(reference.len(), mic.len());
            let mut wet = dry.clone();
            expected_chain.process_block(&mut wet);
            assert_ne!(wet, dry);
            let visualized = if pass == 3 { &dry } else { &wet };
            assert_eq!(
                audio_rx.try_iter().collect::<Vec<_>>().as_slice(),
                visualized.as_slice()
            );
            // The recorder queue carries paired PCM16 frames (the mix is the processed stem).
            let recorded: Vec<f32> = std::iter::from_fn(|| setup.record_rx.pop()).map(|f| f32::from(f.processed) / 32767.0).collect();
            assert_eq!(recorded.len(), N);
            for i in 0..N {
                let song = backing.samples[pass * N + i] * 0.5;
                let master = if pass == 2 { 0.0 } else { volume };
                let mix = wet[i] as f32 / 32767.0 + song;
                assert!((out[i] - mix * master).abs() < 1e-6);
                assert!((recorded[i] - mix.clamp(-1.0, 1.0)).abs() < 1.5 / 32767.0, "recording is pre-master");
                if pass != 0 {
                    assert_eq!(mic[i], dry[i] as f32 / 32767.0);
                    assert!((reference[i] - song * master).abs() < 1e-6);
                }
            }
        }
    }
}
