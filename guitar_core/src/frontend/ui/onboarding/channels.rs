//! A silent selected jack and one clearly active alternative merit a suggestion,
//! not an automatic switch: another channel may carry a microphone or loopback.

use super::*;
use crate::backend::capture::{InputRoute, SURVEY_CHANNELS};
use std::sync::{Arc, Weak};
use std::time::Duration;

const HOLD: Duration = Duration::from_millis(900);

#[derive(Default)]
pub(super) struct ChannelGuide {
    stream: Weak<InputRoute>,
    held: [Option<(u16, Instant)>; SURVEY_CHANNELS],
    example_selected: u16,
}

fn suggestion(peaks: &[u16], selected: usize) -> Option<usize> {
    // Silence/quiet on the selected jack, >= -42 dBFS on the candidate; if
    // another input is within 12 dB of it the evidence is ambiguous.
    if *peaks.get(selected)? > 64 {
        return None;
    }
    let (best, &peak) = peaks.iter().enumerate().max_by_key(|&(_, v)| v)?;
    (peak >= 256
        && peaks
            .iter()
            .enumerate()
            .all(|(i, &other)| i == best || u32::from(other) * 4 < u32::from(peak)))
    .then_some(best)
}

impl ChannelGuide {
    fn observe(&mut self, peaks: [u16; SURVEY_CHANNELS], now: Instant) -> [u16; SURVEY_CHANNELS] {
        std::array::from_fn(|i| {
            let value = peaks[i];
            if self.held[i].is_some_and(|(_, at)| now.duration_since(at) > HOLD) {
                self.held[i] = None;
            }
            if value > 0 && self.held[i].is_none_or(|(v, _)| value >= v) {
                self.held[i] = Some((value, now));
            }
            self.held[i].map_or(0, |(v, _)| v)
        })
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, io: &mut SetupFrame<'_>, example: bool, busy: bool) -> bool {
        let route = &io.devices.input_route;
        let count = if example { 2 } else { route.count() };
        if count < 2 || busy {
            return false;
        }
        let selected = if example {
            self.example_selected
        } else {
            route.selected()
        };
        let candidate = if example {
            suggestion(&[0, 8192], usize::from(selected))
        } else {
            if !self.stream.ptr_eq(&Arc::downgrade(route)) {
                self.stream = Arc::downgrade(route);
                self.held = [None; SURVEY_CHANNELS];
            }
            let peaks = self.observe(route.take_peaks(), Instant::now());
            suggestion(&peaks[..usize::from(count).min(SURVEY_CHANNELS)], usize::from(selected))
        };
        let mut pick = None;
        ui.add_enabled_ui(!io.recording, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(tr("Interface channel", "Canal da interface"));
                egui::ComboBox::from_id_salt("onboarding_input_jack")
                    .selected_text(trf!("Input {}", "Entrada {}", selected + 1))
                    .width(95.0)
                    .show_ui(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("jack_list").show_rows(
                            ui,
                            ui.spacing().interact_size.y,
                            usize::from(count),
                            |ui, rows| {
                                for i in rows {
                                    if ui
                                        .selectable_label(
                                            i == usize::from(selected),
                                            trf!("Input {}", "Entrada {}", i + 1),
                                        )
                                        .clicked()
                                    {
                                        pick = Some(i as u16);
                                    }
                                }
                            },
                        );
                    })
                    .response
                    .labelled_by(label.id);
            });
            if let Some(index) = candidate {
                let n = index + 1;
                ui.label(trf!(
                    "Input {} is quiet. Signal detected on input {n}.",
                    "A entrada {} está silenciosa. Há sinal na entrada {n}.",
                    selected + 1
                ));
                if ui.button(trf!("Use input {n}", "Usar entrada {n}")).clicked() {
                    pick = Some(index as u16);
                }
            }
        });
        if let Some(index) = pick {
            if example {
                self.example_selected = index;
            } else {
                io.devices.choose_input_channel(index, io.settings);
            }
            self.held = [None; SURVEY_CHANNELS];
        }
        candidate.is_some() && pick.is_none()
    }

    pub(super) fn example_has_signal(&self) -> bool {
        self.example_selected == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn onboarding_jack_hint_requires_one_clear_alternative_and_expires() {
        assert_eq!(suggestion(&[0, 8200], 0), Some(1));
        assert_eq!(suggestion(&[0, 8200], 1), None);
        assert_eq!(suggestion(&[8192, 0], 0), None);
        assert_eq!(suggestion(&[0, 0], 0), None);
        assert_eq!(suggestion(&[0, 150], 0), None);
        assert_eq!(suggestion(&[0, 8000, 6000], 0), None);
        assert_eq!(suggestion(&[0, 0], 20), None);
        let mut guide = ChannelGuide::default();
        let now = Instant::now();
        let mut values = [0; SURVEY_CHANNELS];
        values[1] = 8192;
        guide.observe(values, now);
        assert_eq!(
            guide.observe([0; SURVEY_CHANNELS], now + Duration::from_millis(200))[1],
            8192
        );
        assert_eq!(guide.observe([0; SURVEY_CHANNELS], now + Duration::from_secs(1))[1], 0);
    }
}
