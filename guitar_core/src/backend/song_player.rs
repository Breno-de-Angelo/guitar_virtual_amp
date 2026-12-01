//! Song playback engine for the tab player: a SoundFont synthesizer driven
//! by the score's note events, plus an optional backing track (an audio file
//! the user loaded, or the one embedded in a Guitar Pro 8 file).
//!
//! ## Threading
//!
//! The engine lives behind an `Arc<Mutex<_>>` so it survives output-stream
//! rebuilds (device or buffer-size changes). The realtime output callback
//! only ever calls `try_lock`: if the UI thread happens to hold the lock, the
//! song is silent for that one callback, but the guitar signal is never
//! delayed. UI-side calls hold the lock only for quick state changes;
//! expensive work (decoding audio, building synthesizers, building the
//! timeline) is done before taking it. Playback position is published
//! through atomics so the UI can draw the cursor every frame without locking.
//!
//! Both the synth and the backing track are advanced by the same
//! output-sample clock, so they cannot drift apart from each other.
//!
//! A *preview* clip (e.g. a YouTube result heard before transcribing it)
//! plays on its own, without a song loaded and without moving the tab's
//! playhead: see [`SongPlayer::start_preview`].

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

use crate::backend::audio_file::DecodedAudio;
use crate::backend::practice_tap::PracticeTap;
use crate::shared::tab::timeline::{NoteEvent, PITCH_BEND_RANGE, SyncMap, Timeline};

/// Frames rendered between event checks: note timing resolution is
/// `CHUNK_FRAMES / sample_rate` (1.3 ms at 48 kHz).
const CHUNK_FRAMES: usize = 64;

/// Per-channel synth setup sent once per song: `(channel, program, volume)`.
pub type ChannelSetup = Vec<(u8, u8, u8)>;

/// Sets up `synth`'s channels for a song: program, volume, and the pitch
/// bend range the timeline's bends assume ([`PITCH_BEND_RANGE`]).
pub fn set_up_channels(synth: &mut Synthesizer, setup: &[(u8, u8, u8)]) {
    for &(channel, program, volume) in setup {
        let ch = channel as i32;
        synth.process_midi_message(ch, 0xC0, program as i32, 0);
        synth.process_midi_message(ch, 0xB0, 7, volume as i32);
        // RPN 0 (pitch bend sensitivity), then the null RPN.
        synth.process_midi_message(ch, 0xB0, 0x65, 0);
        synth.process_midi_message(ch, 0xB0, 0x64, 0);
        synth.process_midi_message(ch, 0xB0, 0x06, PITCH_BEND_RANGE as i32);
        synth.process_midi_message(ch, 0xB0, 0x26, 0);
        synth.process_midi_message(ch, 0xB0, 0x65, 127);
        synth.process_midi_message(ch, 0xB0, 0x64, 127);
    }
}

/// Plays one timeline event on `synth` (`play` false skips note-ons, for
/// muted tracks).
pub fn send_event(synth: &mut Synthesizer, ev: &NoteEvent, play: bool) {
    let ch = ev.channel as i32;
    if let Some(semitones) = ev.bend {
        let value = (8192.0 + semitones / PITCH_BEND_RANGE * 8192.0).round().clamp(0.0, 16383.0) as i32;
        synth.process_midi_message(ch, 0xE0, value & 0x7F, value >> 7);
    } else if ev.velocity == 0 {
        synth.note_off(ch, ev.key as i32);
    } else if play {
        synth.note_on(ch, ev.key as i32, ev.velocity as i32);
    }
}

/// Read-only playback state published by the audio thread.
#[derive(Debug, Default)]
pub struct PlayerStatus {
    playing: AtomicBool,
    score_secs: AtomicU64,
    audio_secs: AtomicU64,
    output_rate: AtomicU32,
    counting_in: AtomicBool,
    loop_passes: AtomicU32,
    /// Score seconds (f32) and wrap count from the *same* publication. A
    /// UI frame reading these separately across a wrap can discard a pass.
    practice_clock: AtomicU64,
    previewing: AtomicBool,
    preview_secs: AtomicU64,
}

impl PlayerStatus {
    pub fn playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
    /// Current position in score time (see `shared::tab::timeline`).
    pub fn score_secs(&self) -> f64 {
        f64::from_bits(self.score_secs.load(Ordering::Relaxed))
    }
    /// Current position in the backing track, in seconds.
    pub fn audio_secs(&self) -> f64 {
        f64::from_bits(self.audio_secs.load(Ordering::Relaxed))
    }
    pub fn output_rate(&self) -> u32 {
        self.output_rate.load(Ordering::Relaxed)
    }
    /// The count-in clicks are playing (the song starts after them).
    pub fn counting_in(&self) -> bool {
        self.counting_in.load(Ordering::Relaxed)
    }
    /// How many times playback jumped from the loop end back to its start.
    pub fn loop_passes(&self) -> u32 {
        self.loop_passes.load(Ordering::Relaxed)
    }
    /// Atomic pair for dating guitar batches. The original f64 score clock
    /// remains available to the timeline; f32 resolves <0.25 ms at one hour.
    pub(crate) fn practice_position(&self) -> (f64, u32) {
        let stamp = self.practice_clock.load(Ordering::Relaxed);
        (f64::from(f32::from_bits(stamp as u32)), (stamp >> 32) as u32)
    }
    /// The preview clip is playing.
    pub fn previewing(&self) -> bool {
        self.previewing.load(Ordering::Relaxed)
    }
    /// Position in the preview clip, in seconds.
    pub fn preview_secs(&self) -> f64 {
        f64::from_bits(self.preview_secs.load(Ordering::Relaxed))
    }
}
/// A clip played on its own (see [`SongPlayer::start_preview`]).
struct Preview {
    audio: Arc<DecodedAudio>,
    secs: f64,
    playing: bool,
}

/// Clicks before playback starts, so the player can come in on time.
#[derive(Clone, Copy, Debug)]
struct CountIn {
    /// Output samples per beat.
    period: u64,
    total: u64,
    elapsed: u64,
}

/// Length of a count-in click, seconds.
const COUNT_IN_CLICK_SECS: f64 = 0.03;

pub struct PlayerEngine {
    output_rate: u32,
    soundfont: Option<Arc<SoundFont>>,
    synth: Option<Synthesizer>,
    channel_setup: ChannelSetup,
    timeline: Option<Arc<Timeline>>,
    track_enabled: Vec<bool>,
    backing: Option<Arc<DecodedAudio>>,
    use_backing: bool,
    /// Each track's instrument isolated from the recording (same timeline
    /// as `backing`, aligned by `sync`), and whether it plays.
    track_audio: Vec<Option<Arc<DecodedAudio>>>,
    track_audio_on: Vec<bool>,
    sync: SyncMap,
    playing: bool,
    score_secs: f64,
    audio_secs: f64,
    speed: f64,
    next_event: usize,
    synth_gain: f32,
    backing_gain: f32,
    left: Vec<f32>,
    right: Vec<f32>,
    status: Arc<PlayerStatus>,
    /// `(start, end)` in score seconds: playback jumps back at the end.
    loop_range: Option<(f64, f64)>,
    count_in: Option<CountIn>,
    preview: Option<Preview>,
}

impl PlayerEngine {
    fn new(status: Arc<PlayerStatus>) -> Self {
        Self {
            output_rate: 48_000,
            soundfont: None,
            synth: None,
            channel_setup: Vec::new(),
            timeline: None,
            track_enabled: Vec::new(),
            backing: None,
            use_backing: true,
            track_audio: Vec::new(),
            track_audio_on: Vec::new(),
            sync: SyncMap::default(),
            playing: false,
            score_secs: 0.0,
            audio_secs: 0.0,
            speed: 1.0,
            next_event: 0,
            synth_gain: 1.0,
            backing_gain: 1.0,
            left: vec![0.0; CHUNK_FRAMES],
            right: vec![0.0; CHUNK_FRAMES],
            status,
            loop_range: None,
            count_in: None,
            preview: None,
        }
    }

    /// The whole recording plays.
    fn mix_active(&self) -> bool {
        self.use_backing && self.backing.is_some()
    }

    fn track_audio_playing(&self) -> impl Iterator<Item = &Arc<DecodedAudio>> {
        self.track_audio.iter().zip(&self.track_audio_on).filter(|(_, on)| **on).filter_map(|(a, _)| a.as_ref())
    }

    /// Some of the recording plays (whole or isolated tracks): the clock
    /// follows it, at its own speed.
    fn backing_active(&self) -> bool {
        self.mix_active() || self.track_audio_playing().next().is_some()
    }

    /// Length of the recording audio that plays, seconds.
    fn recording_secs(&self) -> f64 {
        let mix = self.backing.as_ref().filter(|_| self.mix_active()).map_or(0.0, |b| b.duration_secs());
        self.track_audio_playing().map(|a| a.duration_secs()).fold(mix, f64::max)
    }

    fn apply_channel_setup(&mut self) {
        let Some(synth) = &mut self.synth else { return };
        synth.reset();
        set_up_channels(synth, &self.channel_setup);
    }

    fn silence(&mut self) {
        if let Some(synth) = &mut self.synth {
            synth.note_off_all(false);
        }
    }

    /// Moves the playhead to `score_secs`, keeping the backing track aligned.
    fn seek_score(&mut self, score_secs: f64) {
        self.score_secs = score_secs.max(0.0);
        if self.backing_active() {
            self.audio_secs = self.sync.score_to_audio(self.score_secs).max(0.0);
            // When the song starts before the audio offset, start at audio 0.
            self.score_secs = self.sync.audio_to_score(self.audio_secs);
        } else {
            self.audio_secs = self.sync.score_to_audio(self.score_secs).max(0.0);
        }
        self.resync_events();
        self.publish();
    }

    fn resync_events(&mut self) {
        self.silence();
        self.next_event = self
            .timeline
            .as_ref()
            .map(|t| t.events.partition_point(|e| e.secs < self.score_secs))
            .unwrap_or(0);
    }

    fn publish(&self) {
        self.status.playing.store(self.playing, Ordering::Relaxed);
        self.status.score_secs.store(self.score_secs.to_bits(), Ordering::Relaxed);
        // Round toward the past: a position just before the exclusive loop
        // end must never become a beat *at* the end on the practice clock.
        let mut secs = self.score_secs as f32;
        if f64::from(secs) > self.score_secs { secs = secs.next_down(); }
        let stamp = u64::from(self.status.loop_passes()) << 32 | u64::from(secs.to_bits());
        self.status.practice_clock.store(stamp, Ordering::Relaxed);
        self.status.audio_secs.store(self.audio_secs.to_bits(), Ordering::Relaxed);
        self.status.counting_in.store(self.count_in.is_some(), Ordering::Relaxed);
    }

    /// Mixes count-in clicks into `chunk`. Returns `false` once it's over.
    fn render_count_in(&mut self, chunk: &mut [f32]) -> bool {
        let rate = self.output_rate.max(1) as f64;
        let Some(ci) = &mut self.count_in else { return false };
        let click_len = (COUNT_IN_CLICK_SECS * rate) as u64;
        for sample in chunk.iter_mut() {
            if ci.elapsed >= ci.total {
                break;
            }
            let in_beat = ci.elapsed % ci.period.max(1);
            if in_beat < click_len {
                let first = ci.elapsed < ci.period;
                let freq = if first { 1800.0 } else { 1300.0 };
                let env = 1.0 - in_beat as f64 / click_len as f64;
                let t = in_beat as f64 / rate;
                *sample += ((t * freq * std::f64::consts::TAU).sin() * env * env * 0.35) as f32;
            }
            ci.elapsed += 1;
        }
        if ci.elapsed >= ci.total {
            self.count_in = None;
            return false;
        }
        true
    }

    fn end_secs(&self) -> f64 {
        let score_end = self.timeline.as_ref().map(|t| t.duration_secs).unwrap_or(0.0);
        // Let the last notes ring out briefly before stopping.
        let score_end = score_end + 1.0;
        if self.backing_active() {
            self.sync.audio_to_score(self.recording_secs()).max(score_end)
        } else {
            score_end
        }
    }

    /// The song and the preview never play together.
    fn pause_preview(&mut self) {
        if let Some(p) = &mut self.preview {
            p.playing = false;
        }
        self.publish_preview();
    }
    fn publish_preview(&self) {
        let (playing, secs) = self.preview.as_ref().map_or((false, 0.0), |p| (p.playing, p.secs));
        self.status.previewing.store(playing, Ordering::Relaxed);
        self.status.preview_secs.store(secs.to_bits(), Ordering::Relaxed);
    }
    /// Mixes the preview clip into `out`; it stops (but stays loaded) at its end.
    fn render_preview(&mut self, out: &mut [f32]) {
        let rate = self.output_rate.max(1) as f64;
        let Some(preview) = self.preview.as_mut().filter(|p| p.playing) else { return };
        for (i, sample) in out.iter_mut().enumerate() {
            *sample += preview.audio.sample_at(preview.secs + i as f64 / rate);
        }
        preview.secs += out.len() as f64 / rate;
        if preview.secs >= preview.audio.duration_secs() {
            preview.playing = false;
        }
        self.publish_preview();
    }
    /// Mixes the next `out.len()` mono frames of song audio into `out`.
    /// Called from the realtime output callback.
    pub fn render(&mut self, out: &mut [f32]) {
        self.render_preview(out);
        if !self.playing || self.timeline.is_none() {
            return;
        }
        let rate = self.output_rate.max(1) as f64;
        let end = self.end_secs();
        for chunk in out.chunks_mut(CHUNK_FRAMES) {
            if self.count_in.is_some() && self.render_count_in(chunk) {
                continue;
            }
            let n = chunk.len();
            let dt = n as f64 / rate;
            let audio_start = self.audio_secs;
            // Only playing *into* the loop end wraps (not a seek past it).
            let before_loop_end = self.loop_range.is_some_and(|(_, end)| self.score_secs < end);
            let new_score = if self.backing_active() {
                self.audio_secs += dt;
                self.sync.audio_to_score(self.audio_secs)
            } else {
                let score = self.score_secs + dt * self.speed;
                self.audio_secs = self.sync.score_to_audio(score).max(0.0);
                score
            };

            if let (Some(timeline), Some(synth)) = (&self.timeline, &mut self.synth) {
                let events = &timeline.events;
                // Notes after the loop end would start, then fade out under
                // the jump back.
                let events_until = match self.loop_range {
                    Some((_, loop_end)) if before_loop_end => new_score.min(loop_end),
                    _ => new_score,
                };
                while let Some(ev) = events.get(self.next_event) {
                    if ev.secs >= events_until {
                        break;
                    }
                    let enabled = self.track_enabled.get(ev.track as usize).copied().unwrap_or(true);
                    send_event(synth, ev, enabled);
                    self.next_event += 1;
                }
                synth.render(&mut self.left[..n], &mut self.right[..n]);
                let gain = self.synth_gain * 0.5;
                for (i, sample) in chunk.iter_mut().enumerate() {
                    *sample += (self.left[i] + self.right[i]) * gain;
                }
            }
            self.score_secs = new_score;
            // This chunk's backing audio still comes from before the jump
            // (`audio_start`), so the recording doesn't skip.
            if let Some((start, loop_end)) = self.loop_range
                && before_loop_end
                && self.score_secs >= loop_end
            {
                self.status.loop_passes.fetch_add(1, Ordering::Relaxed);
                self.seek_score(start); // Publishes the new position *and* pass together.
            }

            if self.mix_active()
                && let Some(backing) = &self.backing
            {
                for (i, sample) in chunk.iter_mut().enumerate() {
                    *sample += backing.sample_at(audio_start + i as f64 / rate) * self.backing_gain;
                }
            }
            for track in self.track_audio.iter().zip(&self.track_audio_on).filter(|(_, on)| **on).filter_map(|(a, _)| a.as_ref()) {
                for (i, sample) in chunk.iter_mut().enumerate() {
                    *sample += track.sample_at(audio_start + i as f64 / rate) * self.backing_gain;
                }
            }

            if self.score_secs >= end {
                self.playing = false;
                self.silence();
                break;
            }
        }
        self.publish();
    }
}

/// Cloneable handle shared by the UI and the audio callback.
#[derive(Clone)]
pub struct SongPlayer {
    engine: Arc<Mutex<PlayerEngine>>,
    status: Arc<PlayerStatus>,
    pub(crate) practice_tap: Arc<PracticeTap>,
}

impl Default for SongPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SongPlayer {
    pub fn new() -> Self {
        let status = Arc::new(PlayerStatus::default());
        status.output_rate.store(48_000, Ordering::Relaxed);
        Self {
            engine: Arc::new(Mutex::new(PlayerEngine::new(status.clone()))),
            status,
            practice_tap: Arc::new(PracticeTap::default()),
        }
    }

    pub fn status(&self) -> &PlayerStatus {
        &self.status
    }

    fn with<R>(&self, f: impl FnOnce(&mut PlayerEngine) -> R) -> R {
        let mut engine = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut engine)
    }

    /// Realtime-safe render entry point for the output callback: never
    /// blocks, and leaves `out` untouched if the engine is busy.
    pub fn try_render(&self, out: &mut [f32]) {
        if let Ok(mut engine) = self.engine.try_lock() {
            engine.render(out);
        }
    }

    /// Called whenever an output stream is (re)built for a device.
    pub fn set_output_rate(&self, rate: u32) {
        self.practice_tap.stream_changed();
        let rate = rate.max(1);
        self.status.output_rate.store(rate, Ordering::Relaxed);
        let soundfont = self.with(|e| {
            if e.output_rate == rate {
                return None;
            }
            e.output_rate = rate;
            e.soundfont.clone()
        });
        if let Some(sf) = soundfont {
            self.set_soundfont(sf);
        }
    }

    /// Installs a SoundFont, building a synthesizer for the current output
    /// rate outside the lock.
    pub fn set_soundfont(&self, soundfont: Arc<SoundFont>) {
        let rate = self.status.output_rate();
        let mut settings = SynthesizerSettings::new(rate as i32);
        settings.block_size = CHUNK_FRAMES;
        let synth = match Synthesizer::new(&soundfont, &settings) {
            Ok(s) => s,
            Err(e) => {
                log::error!("Falha ao criar o sintetizador: {e:?}");
                return;
            }
        };
        let old = self.with(|e| {
            e.soundfont = Some(soundfont);
            let old = e.synth.replace(synth);
            e.apply_channel_setup();
            e.resync_events();
            old
        });
        // Dropped here, on the caller's thread, not on the audio thread.
        drop(old);
    }

    pub fn has_synth(&self) -> bool {
        self.with(|e| e.synth.is_some())
    }

    /// Loads a new song, stopping playback and rewinding to the start.
    pub fn set_song(&self, timeline: Arc<Timeline>, channels: ChannelSetup, track_count: usize) {
        self.replace_song(Some(timeline), channels, track_count);
    }

    /// Unloads the song and its recordings, keeping the SoundFont and independent preview.
    pub fn clear_song(&self) {
        self.replace_song(None, Vec::new(), 0);
    }

    fn replace_song(&self, timeline: Option<Arc<Timeline>>, channels: ChannelSetup, track_count: usize) {
        let old = self.with(|e| {
            e.playing = false;
            e.loop_range = None;
            e.count_in = None;
            e.channel_setup = channels;
            e.track_enabled = vec![true; track_count];
            let old = (
                std::mem::replace(&mut e.timeline, timeline),
                e.backing.take(),
                std::mem::replace(&mut e.track_audio, vec![None; track_count]),
            );
            e.track_audio_on = vec![false; track_count];
            e.use_backing = true;
            e.sync = SyncMap::default();
            e.status.loop_passes.store(0, Ordering::Relaxed);
            e.apply_channel_setup();
            e.seek_score(0.0);
            old
        });
        // Release the old timeline and recordings outside the audio engine lock.
        drop(old);
    }

    pub fn set_backing(&self, backing: Option<Arc<DecodedAudio>>, sync: SyncMap) {
        let old = self.with(|e| {
            let old = std::mem::replace(&mut e.backing, backing);
            e.sync = sync;
            let pos = e.score_secs;
            e.seek_score(pos);
            old
        });
        drop(old);
    }

    /// Changes the score/audio alignment, keeping the audio position when a
    /// backing track is playing (the cursor jumps, the music doesn't).
    pub fn set_sync(&self, sync: SyncMap) {
        self.with(|e| {
            e.sync = sync;
            if e.backing_active() {
                e.score_secs = e.sync.audio_to_score(e.audio_secs);
                e.resync_events();
                e.publish();
            }
        });
    }

    pub fn set_use_backing(&self, use_backing: bool) {
        self.with(|e| {
            if e.use_backing != use_backing {
                e.use_backing = use_backing;
                let pos = e.score_secs;
                e.seek_score(pos);
            }
        });
    }

    pub fn play(&self) {
        self.with(|e| {
            if e.timeline.is_none() {
                return;
            }
            if e.score_secs >= e.end_secs() - 1.0 {
                e.seek_score(0.0);
            }
            e.pause_preview();
            e.playing = true;
            e.publish();
        });
    }

    /// Plays `beats` clicks `beat_secs` apart, then starts the song.
    pub fn play_with_count_in(&self, beats: u32, beat_secs: f64) {
        self.with(|e| {
            if e.timeline.is_none() {
                return;
            }
            if e.score_secs >= e.end_secs() - 1.0 {
                e.seek_score(0.0);
            }
            e.pause_preview();
            let period = (beat_secs.clamp(0.1, 4.0) * e.output_rate.max(1) as f64) as u64;
            e.count_in = (beats > 0).then_some(CountIn { period, total: period * beats as u64, elapsed: 0 });
            e.playing = true;
            e.publish();
        });
    }

    /// Repeats `start..end` (score seconds) until cleared with `None`.
    pub fn set_loop(&self, range: Option<(f64, f64)>) {
        self.with(|e| {
            e.loop_range = range.filter(|(a, b)| b > a);
            if let Some((start, end)) = e.loop_range
                && (e.score_secs < start - 0.01 || e.score_secs >= end)
            {
                e.seek_score(start);
            }
        });
    }

    pub fn pause(&self) {
        self.with(|e| {
            e.playing = false;
            e.count_in = None;
            e.silence();
            e.publish();
        });
    }

    pub fn stop(&self) {
        self.with(|e| {
            e.playing = false;
            e.count_in = None;
            let start = e.loop_range.map(|(a, _)| a).unwrap_or(0.0);
            e.seek_score(start);
        });
    }

    pub fn seek(&self, score_secs: f64) {
        self.with(|e| e.seek_score(score_secs));
    }

    /// Moves to a backing-track position, even one before the first bar
    /// (e.g. to listen to the intro while tapping the sync point).
    pub fn seek_audio(&self, audio_secs: f64) {
        self.with(|e| {
            e.audio_secs = audio_secs.max(0.0);
            e.score_secs = e.sync.audio_to_score(e.audio_secs);
            e.resync_events();
            e.publish();
        });
    }

    /// Playback speed for synth-only playback (the backing track always
    /// plays at its own speed).
    pub fn set_speed(&self, speed: f64) {
        self.with(|e| e.speed = speed.clamp(0.25, 2.0));
    }

    pub fn set_track_enabled(&self, enabled: Vec<bool>) {
        self.with(|e| {
            if let (Some(timeline), Some(synth)) = (&e.timeline, &mut e.synth) {
                for (track, (&now, &before)) in enabled.iter().zip(&e.track_enabled).enumerate() {
                    for ch in timeline.channels_of(track) {
                        // Tracks can share a channel (every drum track is on 9):
                        // only cut it when none of them still plays.
                        let shared_still_on = (0..timeline.track_channels.len()).any(|other| {
                            other != track
                                && timeline.channels_of(other).any(|c| c == ch)
                                && enabled.get(other).copied().unwrap_or(true)
                        });
                        if before && !now && !shared_still_on {
                            // Immediately: long releases (strings, pads) would ring on for seconds.
                            synth.note_off_all_channel(ch as i32, true);
                        }
                    }
                }
            }
            e.track_enabled = enabled;
        });
    }

    /// Track `track`'s isolated recording audio (it plays once enabled
    /// with [`SongPlayer::set_track_audio_on`]).
    pub fn set_track_audio(&self, track: usize, audio: Option<Arc<DecodedAudio>>) {
        let old = self.with(|e| {
            let clock = e.backing_active();
            if e.track_audio.len() <= track {
                e.track_audio.resize(track + 1, None);
            }
            let old = std::mem::replace(&mut e.track_audio[track], audio);
            if clock != e.backing_active() {
                let pos = e.score_secs;
                e.seek_score(pos);
            }
            old
        });
        // Dropped here, not on the audio thread.
        drop(old);
    }

    /// Which tracks play their isolated recording audio.
    pub fn set_track_audio_on(&self, on: Vec<bool>) {
        self.with(|e| {
            let clock = e.backing_active();
            e.track_audio_on = on;
            if clock != e.backing_active() {
                // Switching between the synth's clock and the recording's.
                let pos = e.score_secs;
                e.seek_score(pos);
            }
        });
    }

    pub fn set_gains(&self, synth_gain: f32, backing_gain: f32) {
        self.with(|e| {
            e.synth_gain = synth_gain.max(0.0);
            e.backing_gain = backing_gain.max(0.0);
        });
    }
    /// Plays `audio` from `start_secs` on its own, pausing the song (a new
    /// clip replaces the previous one).
    pub fn start_preview(&self, audio: Arc<DecodedAudio>, start_secs: f64) {
        let old = self.with(|e| {
            if e.playing {
                e.playing = false;
                e.count_in = None;
                e.silence();
                e.publish();
            }
            let secs = start_secs.clamp(0.0, audio.duration_secs());
            let old = e.preview.replace(Preview { audio, secs, playing: true });
            e.publish_preview();
            old
        });
        // Dropped here, on the caller's thread, not on the audio thread.
        drop(old);
    }
    /// Pauses or resumes the preview clip (from the start once it ended).
    pub fn set_preview_playing(&self, playing: bool) {
        self.with(|e| {
            if let Some(p) = &mut e.preview {
                if playing && p.secs >= p.audio.duration_secs() {
                    p.secs = 0.0;
                }
                p.playing = playing;
            }
            e.publish_preview();
        });
    }
    pub fn seek_preview(&self, secs: f64) {
        self.with(|e| {
            if let Some(p) = &mut e.preview {
                p.secs = secs.clamp(0.0, p.audio.duration_secs());
            }
            e.publish_preview();
        });
    }
    /// Stops and unloads the preview clip.
    pub fn stop_preview(&self) {
        let old = self.with(|e| {
            let old = e.preview.take();
            e.publish_preview();
            old
        });
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::tab::model::{MasterBar, Score};

    /// Two 4/4 bars at 120 bpm: 4 seconds of score, no notes.
    fn two_bar_timeline() -> Arc<Timeline> {
        let bar = MasterBar { numerator: 4, denominator: 4, ..Default::default() };
        let score = Score { initial_tempo: 120.0, bars: vec![bar.clone(), bar], ..Default::default() };
        Arc::new(Timeline::build(&score))
    }

    fn player_at(rate: u32) -> SongPlayer {
        let player = SongPlayer::new();
        player.set_output_rate(rate);
        player.set_song(two_bar_timeline(), Vec::new(), 0);
        player
    }

    #[test]
    fn preview_plays_without_a_song_and_pauses_it() {
        let player = SongPlayer::new();
        player.set_output_rate(1000);
        let clip = Arc::new(DecodedAudio { samples: vec![0.25; 1500], sample_rate: 1000 });
        player.start_preview(clip.clone(), 0.0);
        let mut buf = vec![0.0; 1000];
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| (*s - 0.25).abs() < 1e-6));
        assert!(player.status().previewing());
        assert!((player.status().preview_secs() - 1.0).abs() < 1e-9);
        // It stops at the end of the clip, and resumes from the start.
        let mut buf = vec![0.0; 1000];
        player.try_render(&mut buf);
        assert!(!player.status().previewing());
        assert_eq!(buf[999], 0.0);
        player.set_preview_playing(true);
        assert_eq!(player.status().preview_secs(), 0.0);
        player.seek_preview(0.5);
        assert!((player.status().preview_secs() - 0.5).abs() < 1e-9);

        // A playing song is paused, and its playhead stays put.
        let player = player_at(1000);
        player.play();
        player.try_render(&mut vec![0.0; 500]);
        player.start_preview(clip, 0.0);
        assert!(!player.status().playing());
        let pos = player.status().score_secs();
        player.try_render(&mut vec![0.0; 500]);
        assert_eq!(player.status().score_secs(), pos);
        player.set_preview_playing(true);
        player.play();
        assert!(!player.status().previewing(), "playing the song pauses the preview");
        player.stop_preview();
        assert!(!player.status().previewing());
        let mut buf = vec![0.0; 100];
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| *s == 0.0));
    }
    #[test]
    fn synth_only_clock_follows_speed() {
        let player = player_at(1000);
        player.set_speed(0.5);
        player.play();
        let mut buf = vec![0.0; 1000];
        player.try_render(&mut buf);
        assert!((player.status().score_secs() - 0.5).abs() < 1e-9);
        assert!(player.status().playing());
    }

    #[test]
    fn playback_stops_after_the_end() {
        let player = player_at(1000);
        player.play();
        let mut buf = vec![0.0; 1000];
        for _ in 0..6 {
            player.try_render(&mut buf);
        }
        assert!(!player.status().playing());
        // Play again from the end restarts at the beginning.
        player.play();
        assert_eq!(player.status().score_secs(), 0.0);
    }

    #[test]
    fn backing_track_is_mixed_with_sync_offset() {
        let player = player_at(1000);
        // 3 seconds of constant 0.5 at 1 kHz.
        let backing = Arc::new(DecodedAudio { samples: vec![0.5; 3000], sample_rate: 1000 });
        // Bar 1 starts 1s into the recording.
        player.set_backing(Some(backing), SyncMap::Linear { offset_secs: 1.0, tempo_ratio: 1.0 });
        player.set_gains(1.0, 0.5);
        player.play();
        // Starting at score 0 means audio position 1s.
        assert!((player.status().audio_secs() - 1.0).abs() < 1e-9);
        let mut buf = vec![0.0; 500];
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| (*s - 0.25).abs() < 1e-6));
        assert!((player.status().score_secs() - 0.5).abs() < 1e-9);
        assert!((player.status().audio_secs() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn isolated_tracks_play_alone_on_the_recordings_clock() {
        let player = player_at(1000);
        player.set_song(two_bar_timeline(), Vec::new(), 2);
        let mix = Arc::new(DecodedAudio { samples: vec![0.5; 3000], sample_rate: 1000 });
        let guitar = Arc::new(DecodedAudio { samples: vec![0.2; 3000], sample_rate: 1000 });
        player.set_backing(Some(mix), SyncMap::Linear { offset_secs: 1.0, tempo_ratio: 1.0 });
        player.set_use_backing(false);
        player.set_speed(0.5);
        player.set_track_audio(0, Some(guitar));
        // Loaded but off: the synth's clock at half speed, silence.
        player.play();
        let mut buf = vec![0.0; 500];
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| *s == 0.0));
        assert!((player.status().score_secs() - 0.25).abs() < 1e-9);
        // On: only the guitar, and the recording's clock (speed 1, synced).
        player.set_track_audio_on(vec![true, false]);
        assert!((player.status().audio_secs() - 1.25).abs() < 1e-9);
        buf.fill(0.0);
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| (*s - 0.2).abs() < 1e-6), "{:?}", &buf[..3]);
        assert!((player.status().score_secs() - 0.75).abs() < 1e-9);
        // With the whole recording back on, both play.
        player.set_use_backing(true);
        buf.fill(0.0);
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| (*s - 0.7).abs() < 1e-6), "{:?} {:?}", &buf[..3], player.status().audio_secs());
    }

    #[test]
    fn changing_sync_moves_cursor_not_audio() {
        let player = player_at(1000);
        let backing = Arc::new(DecodedAudio { samples: vec![0.0; 10_000], sample_rate: 1000 });
        player.set_backing(Some(backing), SyncMap::default());
        player.seek(2.0);
        player.set_sync(SyncMap::Linear { offset_secs: 0.5, tempo_ratio: 1.0 });
        assert!((player.status().audio_secs() - 2.0).abs() < 1e-9);
        assert!((player.status().score_secs() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn loops_jump_back_and_count_passes() {
        let player = player_at(1000);
        player.set_loop(Some((1.0, 2.0)));
        assert!((player.status().score_secs() - 1.0).abs() < 1e-9, "moved into the loop");
        player.play();
        let mut buf = vec![0.0; 500];
        for _ in 0..5 {
            player.try_render(&mut buf);
        }
        // 2.5 s of playback from 1.0 inside a 1 s loop: two wraps.
        assert_eq!(player.status().loop_passes(), 2);
        let pos = player.status().score_secs();
        assert!((1.0..2.0).contains(&pos), "{pos}");
        player.stop();
        assert!((player.status().score_secs() - 1.0).abs() < 1e-9, "stop returns to the loop start");
        player.set_loop(None);
        player.stop();
        assert_eq!(player.status().score_secs(), 0.0);
    }

    #[test]
    fn practice_timing_never_pairs_a_new_pass_with_the_old_position() {
        let status = Arc::new(PlayerStatus::default());
        let mut engine = PlayerEngine::new(status.clone());
        // This f64 would round up to exactly the loop end as the nearest f32.
        engine.seek_score(3600.0 - 1e-6);
        let before = status.practice_position();
        assert!(before.0 < 3600.0 && 3600.0 - before.0 < 0.00025);
        assert_eq!(before.1, 0);
        // Sample the UI between the wrap counter update and seek_score's
        // publish: the old (consistent) observation must still be visible.
        status.loop_passes.fetch_add(1, Ordering::Relaxed);
        assert_eq!(status.practice_position(), before);
        engine.seek_score(3599.0);
        assert_eq!(status.practice_position(), (3599.0, 1));
    }

    #[test]
    fn a_new_song_rewinds_without_the_old_loop_or_backing_sync() {
        let player = player_at(1000);
        player.set_loop(Some((0.0, 1.0)));
        player.play();
        let mut buf = vec![0.0; 500];
        for _ in 0..3 {
            player.try_render(&mut buf);
        }
        assert_eq!(player.status().loop_passes(), 1);
        // Audio 0 in the old recording corresponds to score time 3, not 0.
        let audio = Arc::new(DecodedAudio { samples: vec![0.5; 4000], sample_rate: 1000 });
        player.set_backing(Some(audio.clone()), SyncMap::Linear { offset_secs: -3.0, tempo_ratio: 1.0 });
        assert_eq!(player.status().score_secs(), 3.0);
        player.set_song(two_bar_timeline(), Vec::new(), 1);
        assert_eq!(player.status().loop_passes(), 0);
        assert_eq!((player.status().score_secs(), player.status().audio_secs()), (0.0, 0.0));
        assert!(!player.status().playing());
        assert_eq!(Arc::strong_count(&audio), 1);
    }
    #[test]
    fn seeking_past_the_loop_end_plays_on_without_a_pass() {
        let player = player_at(1000);
        player.set_loop(Some((0.5, 1.5)));
        player.play();
        player.seek(2.0);
        let mut buf = vec![0.0; 500];
        player.try_render(&mut buf);
        assert_eq!(player.status().loop_passes(), 0);
        assert!(player.status().score_secs() > 2.0);
        // A new song drops the loop.
        player.set_song(two_bar_timeline(), Vec::new(), 0);
        player.play();
        for _ in 0..4 {
            player.try_render(&mut buf);
        }
        assert_eq!(player.status().loop_passes(), 0);
    }

    #[test]
    fn count_in_clicks_before_the_song_moves() {
        let player = player_at(1000);
        player.play_with_count_in(2, 0.5);
        assert!(player.status().counting_in());
        let mut buf = vec![0.0; 500];
        player.try_render(&mut buf);
        assert!(buf.iter().any(|s| s.abs() > 0.01), "a click is audible");
        assert_eq!(player.status().score_secs(), 0.0, "song waits");
        player.try_render(&mut vec![0.0; 500]);
        player.try_render(&mut vec![0.0; 64]);
        assert!(!player.status().counting_in());
        player.try_render(&mut vec![0.0; 500]);
        assert!(player.status().score_secs() > 0.4);
    }

    #[test]
    fn disabling_backing_falls_back_to_synth_clock() {
        let player = player_at(1000);
        let backing = Arc::new(DecodedAudio { samples: vec![1.0; 10_000], sample_rate: 1000 });
        player.set_backing(Some(backing), SyncMap::default());
        player.set_use_backing(false);
        player.play();
        let mut buf = vec![0.0; 100];
        player.try_render(&mut buf);
        assert!(buf.iter().all(|s| *s == 0.0));
    }

    /// With a SoundFont (`GVA_SOUNDFONT=<file.sf2>`), a whole-step bend
    /// really raises the sounding pitch by two semitones (the synth takes
    /// the wider pitch-bend range) and leaves the main channel alone.
    #[test]
    fn bends_move_the_synth_pitch() {
        use crate::shared::tab::model::{Bend, ScoreTrack, TabBeat, TabNote, TrackBar};
        let Ok(path) = std::env::var("GVA_SOUNDFONT") else {
            return;
        };
        let sf = Arc::new(SoundFont::new(&mut std::fs::File::open(path).unwrap()).unwrap());
        let note = |bend| TabNote { string: 2, fret: 10, velocity: 100, bend, ..Default::default() };
        let beat = |start, n| TabBeat { start, duration: 1920, value: 2, notes: vec![n], ..Default::default() };
        let track = ScoreTrack {
            tuning: vec![64, 59, 55, 50, 45, 40],
            program: 27,
            volume: 100,
            bars: vec![TrackBar {
                voices: vec![vec![beat(0, note(None)), beat(1920, note(Some(Bend::up(4, false))))]],
            }],
            ..Default::default()
        };
        let bar = MasterBar { numerator: 4, denominator: 4, ..Default::default() };
        let score = Score { initial_tempo: 120.0, bars: vec![bar], tracks: vec![track], ..Default::default() };
        let timeline = Timeline::build(&score);
        let rate = 44_100;
        let mut synth = Synthesizer::new(&sf, &SynthesizerSettings::new(rate)).unwrap();
        set_up_channels(&mut synth, &timeline.channel_setup(&score));
        let (mut l, mut r) = (vec![0f32; 64], vec![0f32; 64]);
        let mut out = Vec::new();
        let mut events = timeline.events.iter().peekable();
        while out.len() < 2 * rate as usize {
            let t = out.len() as f64 / rate as f64;
            while let Some(e) = events.next_if(|e| e.secs <= t) {
                send_event(&mut synth, e, true);
            }
            synth.render(&mut l, &mut r);
            out.extend(l.iter().zip(&r).map(|(a, b)| (a + b) as f64 * 0.5));
        }
        // MIDI pitch from the first autocorrelation peak near the highest.
        let pitch_at = |t: f64| {
            let x = &out[(t * rate as f64) as usize..][..4096];
            let r = |lag: usize| x[..4096 - lag].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f64>();
            let lags = 40..400;
            let best = lags.clone().map(r).fold(f64::MIN, f64::max);
            let lag = lags.clone().find(|&k| r(k) > 0.9 * best && r(k) >= r(k - 1) && r(k) >= r(k + 1)).unwrap();
            let (a, b, c) = (r(lag - 1), r(lag), r(lag + 1));
            let lag = lag as f64 + 0.5 * (a - c) / (a - 2.0 * b + c);
            69.0 + 12.0 * (rate as f64 / lag / 440.0).log2()
        };
        // A4 (69) plain, then bent up to B4 once the bend holds.
        assert!((pitch_at(0.4) - 69.0).abs() < 0.2, "{}", pitch_at(0.4));
        assert!((pitch_at(1.7) - 71.0).abs() < 0.2, "{}", pitch_at(1.7));
    }
}
