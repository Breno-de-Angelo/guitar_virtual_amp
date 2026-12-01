//! A room that fits the synthesized pluck can be much too wet for a player:
//! reverb fills in notes that the stand-in releases earlier than the guitar.
//! Check the proposed late return against *gaps in the recording*, independent
//! of the pluck. A quiet band following loud playing limits how much reflected
//! energy can still be present. This can reduce a fitted reverb, never add
//! one where the search didn't hear it.

use super::features::Target;
use crate::shared::pedals::ReverbParams;

/// Approximate energy envelope of the app's mono reverb, not its tap pattern.
/// Four parallel combs at gain 1/4 give an incoherent single-pass power of 1/4.
/// Average traversal is 28 ms; the early reflections and diffusers introduce
/// about 40 ms of delay. This deliberately does not match individual echoes.
const ROUND_TRIP: f32 = 0.028;
const FIRST_RETURN: f32 = 0.040;
const COMB_POWER: f32 = 0.25;

/// Mix supported by the target, never more than the fit. This is a statistical
/// ceiling, not an RT60 measurement. Short/silent/uninformative recordings
/// leave the search alone. The actual paired-DI estimator doesn't need it.
pub(super) fn supported_mix(target: &Target, room: &ReverbParams) -> f32 {
    let (s, hz, hop) = target.fine_bands();
    let delay = ((FIRST_RETURN / hop).round() as usize).max(1);
    if s.frames < 20 + delay || room.mix <= 0.0 {
        return room.mix;
    }
    let peak = s.db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if peak <= -120.0 {
        return room.mix; // digital silence, not a measured decay
    }
    // Work relative to the direct level, before the final wet/dry crossfade.
    let wet_power = (room.mix / (1.0 - room.mix).max(0.01)).powi(2);
    let mut band_limits = Vec::new();
    for (b, &f) in hz.iter().enumerate() {
        if !(150.0..=8000.0).contains(&f) {
            continue;
        }
        let power: Vec<_> =
            s.db.chunks_exact(s.bands)
                .map(|frame| 10.0f32.powf((frame[b] - peak) / 10.0))
                .collect();
        if power.iter().copied().fold(0.0, f32::max) < 1e-5 {
            continue; // band never within 50 dB of the strongest observation
        }
        // Feedback passes through a one-pole damper each trip. Incoherent
        // energy sums to COMB_POWER/(1-fb²), independently of the frame hop.
        let d = room.damping;
        let omega = std::f32::consts::TAU * f / target.rate() as f32;
        let fb2 = (room.room_size * (1.0 - d)).powi(2) / (1.0 + d * d - 2.0 * d * omega.cos());
        let fb2 = fb2.clamp(0.0, 0.99);
        let retention = fb2.powf(hop / ROUND_TRIP);
        let input = COMB_POWER * (1.0 - retention) / (1.0 - fb2);
        let mut direct = power.clone();
        let mut late = vec![0.0; s.frames];
        for i in delay..s.frames {
            late[i] = retention * late[i - 1] + input * direct[i - delay];
            // The target is already wet. Don't feed its estimated reflections
            // back as new guitar notes: that would suppress real long rooms.
            direct[i] = (power[i] - wet_power * late[i]).max(0.0);
        }
        let strongest = late.iter().copied().fold(0.0, f32::max);
        if strongest <= 1e-12 {
            continue;
        }
        let mut ratios = Vec::new();
        for i in delay..s.frames {
            if late[i] < strongest * 0.000_316 {
                // 35 dB below peak return power
                continue;
            }
            // Let an observed transient move by one STFT hop in either direction.
            let observed = if i + 1 < power.len() {
                power[i - 1].max(power[i]).max(power[i + 1])
            } else {
                power[i]
            };
            ratios.push((observed / late[i]).sqrt());
        }
        if ratios.len() >= 20 {
            // The weakest *repeatable* support, not a single cancellation.
            let idx = (ratios.len() - 1) / 20;
            band_limits.push(*ratios.select_nth_unstable_by(idx, f32::total_cmp).1);
        }
    }
    if band_limits.len() < 3 {
        return room.mix;
    }
    let idx = (band_limits.len() - 1) / 4;
    let ratio = *band_limits.select_nth_unstable_by(idx, f32::total_cmp).1;
    // Allow 6 dB of amplitude uncertainty for unknown rooms/diffusion. Convert
    // wet:direct ratio back to the pedal's linear wet/(wet+direct) mix knob.
    let ratio = 2.0 * ratio;
    room.mix.min(ratio / (1.0 + ratio))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::offline::{RENDER_RATE, render_at},
        shared::pedals::PedalDescription,
        tone::matching,
    };

    fn strikes() -> Vec<f32> {
        let mut state = 17u32;
        let mut x = vec![0.; RENDER_RATE as usize * 6];
        for start in [5000, 31000, 70900, 102000, 142000, 187000, 240000] {
            for i in 0..2300 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (state >> 8) as f32 / 8388608.0 - 1.0;
                x[start + i] = 0.6 * noise * (-5.0 * i as f32 / 2300.0).exp();
            }
        }
        x
    }

    #[test]
    fn rapid_stops_rule_out_a_long_room_but_real_tails_support_it() {
        let dry = strikes();
        let room = ReverbParams {
            room_size: 0.94,
            damping: 0.3,
            mix: 0.45,
        };
        let limit = |x: &[f32]| supported_mix(&Target::new(x, RENDER_RATE), &room);
        // Less than the template's 2% wet switch-off threshold.
        assert!(limit(&dry) < 0.02);
        let wet = render_at(vec![PedalDescription::Reverb(room).into()], &dry, 0.075);
        assert!((limit(&wet) - room.mix).abs() < 0.02);
        // Same direction for a quite different diffuse room: no Freeverb tap
        // coincidences. White reflections start at 23 ms and decay exponentially.
        let mut state = 53u32;
        let mut ir = vec![0.; RENDER_RATE as usize * 3];
        for (i, v) in ir.iter_mut().enumerate().skip(1100) {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (state >> 8) as f32 / 8388608.0 - 1.0;
            *v = noise
                * room
                    .room_size
                    .powf((i - 1100) as f32 / (0.028 * RENDER_RATE as f32));
        }
        let norm = ir.iter().map(|v| v * v).sum::<f32>().sqrt();
        let scale = (0.25 / (1.0 - room.room_size.powi(2))).sqrt() / norm;
        ir.iter_mut().for_each(|v| *v *= scale);
        let diffuse: Vec<_> = dry
            .iter()
            .zip(matching::convolve(&dry, &ir))
            .map(|(d, w)| (1.0 - room.mix) * d + room.mix * w)
            .collect();
        assert!(limit(&diffuse) > 0.39, "{}", limit(&diffuse));
    }

    #[test]
    fn no_decay_evidence_preserves_the_mix_and_never_inserts_a_room() {
        let mut room = ReverbParams {
            room_size: 0.7,
            damping: 0.5,
            mix: 0.18,
        };
        let silent = Target::new(&vec![0.; 48_000], RENDER_RATE);
        assert_eq!(supported_mix(&silent, &room), room.mix);
        let short = Target::new(&[0.1; 128], RENDER_RATE);
        assert_eq!(supported_mix(&short, &room), room.mix);
        room.mix = 0.0;
        assert_eq!(
            supported_mix(&Target::new(&strikes(), RENDER_RATE), &room),
            0.0
        );
    }
}
