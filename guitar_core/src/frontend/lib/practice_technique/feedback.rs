//! Retain the evidence for the last result, not the player's audio. Compute
//! translated text at display time (switching languages also updates it).

use super::{BEND_CENTS, Check, Link, Point, TechniquePractice, quantile};
use crate::shared::i18n::tr;
use crate::shared::tab::model::{Bend, SlideIn};

pub(in crate::frontend::lib) struct Grade {
    pub(in crate::frontend::lib) notes: Vec<bool>,
    pub(super) technique: Option<Observation>,
}
impl Grade {
    pub(in crate::frontend::lib) fn pitches(notes: Vec<bool>) -> Self {
        Self {
            notes,
            technique: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub hit: bool,
    pub focus: usize, // first missed check, or first checked technique
    pub bend: Option<BendReading>,
    pub bend_miss: Option<BendMiss>,
    pub vibrato: Option<VibratoReading>,
}
impl Default for Observation {
    fn default() -> Self {
        Self {
            hit: true,
            focus: 0,
            bend: None,
            bend_miss: None,
            vibrato: None,
        }
    }
}

/// Retry uses the absolute occurrence, not the nearest copy of a repeated bar.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RetryTarget {
    pub name: &'static str,
    pub bar: usize,
    first: f64, // reference attack for a ghost, source for a link
    until: f64, // includes the arrival on the next fret
}
impl RetryTarget {
    /// Never move outside or change a manually selected loop. Allow a half
    /// second to get ready unless the recording or loop starts closer.
    pub(crate) fn start(&self, active_loop: Option<(f64, f64)>) -> Option<f64> {
        let (first, last) = active_loop.unwrap_or((0.0, f64::INFINITY));
        (self.first + 1e-6 >= first && self.until <= last + 1e-6)
            .then(|| (self.first - 0.5).max(first))
    }
}
impl TechniquePractice {
    pub(crate) fn retry_target(&self) -> Option<RetryTarget> {
        let (_, &(on, key, focus)) = self.misses.last_key_value()?;
        let goal = self.goals.get(&on)?;
        Some(RetryTarget {
            name: goal.checks.get(focus)?.label(),
            bar: key.bar,
            first: goal.reference.map_or(goal.on, |(start, _)| start),
            until: goal.until,
        })
    }
}

pub(crate) struct LastTechnique {
    pub name: &'static str,
    pub hit: bool,
    pub hint: &'static str,
    pub bend: Option<BendReading>,
    pub bend_miss: Option<BendMiss>,
    pub vibrato: Option<VibratoReading>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VibratoCue {
    InRange,
    Faster,
    Slower,
    Wider,
    Center,
    Unclear,
}

/// Show fitted rate/depth only on a resolved periodic pitch contour. Depth
/// is the excursion from the local center, not the peak-to-peak distance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VibratoReading {
    pub cue: VibratoCue,
    pub motion: Option<(f64, f64)>, // Hz, cents
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BendStage {
    Attack,
    PreBend,
    Rise,
    Release,
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BendMiss {
    NoClearPitch,
    Pitch {
        stage: BendStage,
        played: i32,
        target: i32,
    },
}
impl BendMiss {
    pub(super) fn pitch(stage: BendStage, played: f64, target: f64) -> Self {
        Self::Pitch {
            stage,
            played: played.round() as i32,
            target: target.round() as i32,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BendReading {
    pub peak_cents: i32,
    pub target_cents: i32,
    pub reached_ms: Option<u32>,
}

pub(super) fn bend_reading(note: &[Point], on: f64, bend: &Bend) -> Option<BendReading> {
    let peak = quantile(note.iter().filter_map(|p| p.cents), 0.95)?;
    let target = i32::from(bend.peak()) * 50;
    // Two consecutive voiced frames near the target, not one jitter spike.
    let reached = note.windows(2).find(|w| {
        w.iter().all(|p| {
            p.cents
                .is_some_and(|v| (v - f64::from(target)).abs() <= BEND_CENTS)
        })
    });
    Some(BendReading {
        peak_cents: peak.round() as i32,
        target_cents: target,
        reached_ms: reached.map(|w| ((w[0].t - on).max(0.0) * 1000.0).round() as u32),
    })
}

impl Check {
    pub(super) fn hint(&self) -> &'static str {
        match self {
            Self::Bend(b) if b.prebend() > 0 => tr(
                "Bend before picking. Follow the written pitch and release.",
                "Faça o bend antes de palhetar. Siga a altura e a soltura escritas.",
            ),
            Self::Bend(b) if b.released() => tr(
                "Reach the written height within 25 cents, then return to the written pitch.",
                "Atinga a altura escrita com margem de 25 cents e volte à altura indicada.",
            ),
            Self::Bend(_) => tr(
                "Start on the fret and land within 25 cents of the written bend.",
                "Comece na casa indicada e chegue a até 25 cents do bend escrito.",
            ),
            Self::SlideIn(SlideIn::FromBelow) => tr(
                "Start below the fret and slide up to it.",
                "Comece abaixo da casa e deslize até ela.",
            ),
            Self::SlideIn(SlideIn::FromAbove) => tr(
                "Start above the fret and slide down to it.",
                "Comece acima da casa e deslize até ela.",
            ),
            Self::SlideOff(by) if *by < 0.0 => tr(
                "Start on the fret and slide down off it.",
                "Comece na casa indicada e saia deslizando para uma nota mais grave.",
            ),
            Self::SlideOff(_) => tr(
                "Start on the fret and slide up off it.",
                "Comece na casa indicada e saia deslizando para uma nota mais aguda.",
            ),
            Self::Link(Link::Shift, _) => tr(
                "Slide to the next fret on this string, then pick it.",
                "Deslize até a próxima casa nessa corda e palhete a nota de chegada.",
            ),
            Self::Link(Link::LegatoSlide, _) => tr(
                "Slide to the next fret without picking again.",
                "Deslize até a próxima casa sem palhetar de novo.",
            ),
            Self::Link(_, _) => tr(
                "Sound both frets with one pick attack; change pitch quickly without a gap.",
                "Faça soar as duas casas com uma palhetada; mude a altura rapidamente, sem pausa.",
            ),
            Self::Vibrato => tr(
                "Hold the note and vary its pitch at 4–8 Hz, at least 20 cents deep.",
                "Sustente a nota e varie a altura de 4 a 8 Hz, com profundidade de pelo menos 20 cents.",
            ),
            Self::Harmonic(_) => tr(
                "Let the high partial ring clearly without the lower string pitch.",
                "Deixe o harmônico agudo soar com clareza, sem a fundamental da corda.",
            ),
            Self::Ghost => tr(
                "Play the written pitch audibly, but more softly than the preceding note.",
                "Toque a altura escrita de forma audível, mas mais fraca que a nota anterior.",
            ),
            Self::Dead => tr(
                "Strike the muted string briefly; there should be an attack but no ringing pitch.",
                "Ataque brevemente a corda abafada: deve haver ataque, mas nenhuma altura sustentada.",
            ),
        }
    }
}
