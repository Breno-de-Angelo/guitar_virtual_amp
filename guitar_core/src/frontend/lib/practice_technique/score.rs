//! Match each *played occurrence* to a monophonic listening task. A GP link
//! lives on the source note; its destination may be in the next played bar.

use super::{Check, Goal, Link, TechniquePractice};
use crate::frontend::lib::practice::{ExpectedBeat, NoteKey};
use crate::shared::tab::model::{Harmonic, ScoreTrack, SlideOut, TabNote};
use crate::shared::tab::timeline::Timeline;

struct Slot<'a> {
    on: f64,
    off: f64,
    key: NoteKey,
    notes: &'a [TabNote],
    solo: bool,
}

impl Slot<'_> {
    fn single(&self) -> Option<&TabNote> {
        match self.notes {
            [n] if self.solo && !n.tie => Some(n),
            _ => None,
        }
    }
}

impl TechniquePractice {
    pub(super) fn prepare(
        track: &ScoreTrack,
        timeline: &Timeline,
        beats: &mut Vec<ExpectedBeat>,
    ) -> Self {
        let mut practice = Self {
            enabled: true,
            ..Self::default()
        };
        if track.percussion || track.tuning.is_empty() {
            return practice;
        }
        let mut slots = Vec::new();
        for occ in &timeline.occurrences {
            let Some(bar) = track.bars.get(occ.bar) else {
                continue;
            };
            for (vi, voice) in bar.voices.iter().enumerate() {
                for (bi, beat) in voice.iter().enumerate() {
                    if !beat.notes.is_empty() && beat.duration > 0 {
                        slots.push(Slot {
                            on: occ.tick_to_secs(beat.start),
                            off: occ
                                .tick_to_secs(beat.start.saturating_add(beat.duration))
                                .min(occ.end_secs),
                            key: NoteKey {
                                bar: occ.bar,
                                voice: vi as u8,
                                beat: bi as u16,
                                note: 0,
                            },
                            notes: &beat.notes,
                            solo: false,
                        });
                    }
                }
            }
        }
        slots.sort_by(|a, b| a.on.total_cmp(&b.on));
        let mut ringing_until = f64::NEG_INFINITY;
        for i in 0..slots.len() {
            // A single note in one voice can still have a second voice ringing
            // across it. Don't assign the mono tracker's line to either string.
            let next = slots.get(i + 1).map_or(f64::INFINITY, |s| s.on);
            let s = &mut slots[i];
            s.solo = s.notes.len() == 1
                && ringing_until <= s.on + 0.001
                && s.off <= next + 0.001
                && next - s.on > 0.002;
            ringing_until = ringing_until.max(s.off);
        }

        let mut extras = Vec::new();
        for (i, s) in slots.iter().enumerate() {
            let Some(n) = s.single() else { continue };
            let Some(open) = n
                .string
                .checked_sub(1)
                .and_then(|s| track.tuning.get(usize::from(s)))
            else {
                continue;
            };
            let open = i32::from(*open).saturating_add(track.capo);
            let pitch = open.saturating_add(n.semitones());
            let mut sounding = pitch;
            let mut checks = Vec::new();
            let mut until = s.off;
            let mut reference = None;
            let mut fundamental = None;
            if n.dead {
                checks.push(Check::Dead);
                until = until.min(s.on + 0.22);
            } else if let Some(harmonic) = n.harmonic {
                match harmonic {
                    Harmonic::Natural => fundamental = Some(open),
                    Harmonic::Artificial | Harmonic::Tapped | Harmonic::Pinch => {
                        fundamental = Some(pitch);
                        sounding =
                            pitch.saturating_add(if harmonic == Harmonic::Pinch { 19 } else { 12 });
                    }
                    Harmonic::Semi => continue, // mixed fretted/partial sound: no purity target
                }
                checks.push(Check::Harmonic(harmonic));
                until = until.min(s.on + 0.3);
            } else if n.ghost {
                // Dynamics, not a device-dependent absolute dB cutoff. Without
                // a nearby ordinary attack we cannot tell "quiet" from gain.
                let Some(prev) = i.checked_sub(1).and_then(|j| slots.get(j)) else {
                    continue;
                };
                if !prev
                    .single()
                    .is_some_and(|p| !p.ghost && !p.dead && p.harmonic.is_none())
                    || s.on - prev.off > 0.35
                {
                    continue;
                }
                reference = Some((prev.on, prev.off));
                checks.push(Check::Ghost);
                until = until.min(s.on + 0.24);
            } else {
                if let Some(bend) = n.bend.as_ref().filter(|b| b.peak() > 0) {
                    checks.push(Check::Bend(bend.clone()));
                }
                if let Some(from) = n.slide_in {
                    checks.push(Check::SlideIn(from));
                }
                match n.slide {
                    Some(SlideOut::Down) => checks.push(Check::SlideOff(-1.0)),
                    Some(SlideOut::Up) => checks.push(Check::SlideOff(1.0)),
                    _ => {}
                }
                if n.hammer || n.slide.is_some_and(SlideOut::to_next) {
                    if let Some((dest, d)) =
                        slots.get(i + 1).and_then(|b| b.single().map(|p| (b, p)))
                        && d.string == n.string
                        && !d.dead
                        && d.harmonic.is_none()
                        && (dest.on - s.off).abs() < 0.025
                        && d.fret != n.fret
                    {
                        let kind = match n.slide {
                            Some(SlideOut::Legato) => Link::LegatoSlide,
                            Some(SlideOut::Shift) => Link::Shift,
                            _ if d.fret > n.fret => Link::Hammer,
                            _ => Link::Pull,
                        };
                        checks.push(Check::Link(
                            kind,
                            (f64::from(d.fret) - f64::from(n.fret)) * 100.0,
                        ));
                        if kind != Link::Shift {
                            practice.legato_into.insert(dest.on.to_bits(), s.on.to_bits());
                        }
                        until = dest.on + ((dest.off - dest.on) * 0.55).min(0.13);
                    }
                }
                if n.vibrato {
                    if checks.is_empty() {
                        until = until.min(s.on + 1.05);
                    }
                    checks.push(Check::Vibrato);
                }
            }
            let Ok(pitch) = u8::try_from(sounding) else {
                continue;
            };
            if checks.is_empty() || pitch > 127 || until <= s.on {
                continue;
            }
            if n.dead || n.ghost || n.harmonic.is_some() {
                extras.push(ExpectedBeat {
                    secs: s.on,
                    notes: vec![(s.key, pitch)],
                });
            }
            // A long release at 25% playback speed still needs its attack.
            // Cap raw input history at twelve seconds (~2.2 MiB, mono 48 kHz).
            let earliest = reference.map_or(s.on, |(on, _)| on);
            practice.history_secs = practice
                .history_secs
                .max(((until - earliest) * 4.0 + 0.75).min(12.0));
            practice.goals.insert(
                s.on.to_bits(),
                Goal {
                    checks,
                    pitch,
                    fundamental,
                    on: s.on,
                    off: s.off,
                    until,
                    reference,
                },
            );
        }
        beats.extend(extras);
        beats.sort_by(|a, b| a.secs.total_cmp(&b.secs));
        practice
    }
}
