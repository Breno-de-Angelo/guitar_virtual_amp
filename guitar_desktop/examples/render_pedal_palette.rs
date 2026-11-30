//! Compare the default palette pedals offline, without recordings or an audio device.
//!
//! ```text
//! cargo run --release -p guitar_desktop --example render_pedal_palette -- --out DIR
//! ```
//!
//! Creates DIR if needed; never replaces an existing WAV. All files are mono
//! 48 kHz, 16-bit PCM. Set the dry phrase's peak to 0.5 FS once, then process its
//! copies in 128-frame blocks from fresh pedal state, without output gain changes.
//! `muted_*` repeats those attacks with a 60 ms envelope so the room and
//! low/high-dispersion spring responses can be auditioned in isolation.
//! RMS and absolute peak are linear full scale (1 FS = 32768 PCM counts), over
//! the whole file and separately over the two seconds of silent input at the end.

use std::{error::Error, fs::File, io::BufWriter, path::Path};

use guitar_core::backend::{offline::RENDER_RATE, pedals::pedal::PedalChain};
use guitar_core::shared::pedals::{
    PedalDescription, PedalInstance, ReverbParams, SpringReverbParams,
};
use guitar_core::tone::pluck::{self, Note};

const PLAY_FRAMES: usize = 3 * RENDER_RATE as usize;
const TAIL_FRAMES: usize = 2 * RENDER_RATE as usize;
const BLOCK_FRAMES: usize = 128;
const USAGE: &str = "usage: render_pedal_palette --out DIR";

fn dry_samples() -> Vec<i16> {
    // (start seconds, end seconds, MIDI pitch, velocity). Repeat E3 softly and
    // loudly, then sustain E4. pluck::render uses a fixed excitation seed.
    let notes = [
        (0.0, 0.5, 52, 0.30),
        (0.75, 1.25, 52, 0.90),
        (1.5, 2.25, 64, 0.80),
    ]
    .map(|(start, end, pitch, velocity)| Note {
        start,
        end,
        pitch,
        velocity,
    });
    let phrase = pluck::render(&notes, PLAY_FRAMES, RENDER_RATE);
    let peak = phrase.iter().fold(0.0_f32, |p, x| p.max(x.abs()));
    let gain = 16_384.0 / peak;
    let mut dry: Vec<_> = phrase
        .into_iter()
        .map(|x| (x * gain).round() as i16)
        .collect();
    dry.resize(PLAY_FRAMES + TAIL_FRAMES, 0);
    dry
}

fn muted_picks(dry: &[i16]) -> Vec<i16> {
    // Same three attacks as the palette phrase, now palm-muted to 60 ms.
    // A cosine release makes it a mute, not a hard cut that itself excites
    // the spring. Follow each stab with silence so its first return is clear.
    let attack = RENDER_RATE as usize / 100; // keep the first 10 ms unmodified
    let release = RENDER_RATE as usize / 20;
    let mut muted = vec![0; dry.len()];
    for start in [
        0,
        3 * RENDER_RATE as usize / 4,
        3 * RENDER_RATE as usize / 2,
    ] {
        for i in 0..attack + release {
            let t = i.saturating_sub(attack) as f32 / (release - 1) as f32;
            let gain = 0.5 * (1.0 + (std::f32::consts::PI * t).cos());
            muted[start + i] = (f32::from(dry[start + i]) * gain).round() as i16;
        }
    }
    muted
}

fn levels(samples: &[i16]) -> (f64, f64) {
    let mut power = 0.0;
    let mut peak = 0.0_f64;
    for &sample in samples {
        let x = f64::from(sample) / 32768.0;
        power += x * x;
        peak = peak.max(x.abs());
    }
    ((power / samples.len() as f64).sqrt(), peak)
}

fn write_wav(path: &Path, samples: &[i16]) -> Result<(), hound::Error> {
    let file = File::create_new(path)?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RENDER_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::new(BufWriter::new(file), spec)?;
    for &sample in samples {
        wav.write_sample(sample)?;
    }
    wav.finalize()
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let dir = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [flag, dir] if flag == "--out" && !dir.is_empty() => Path::new(dir),
        _ => return Err(USAGE.into()),
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;

    use PedalDescription::{EnvelopeFilter, Fuzz, HarmonicTremolo, Reverb, SpringReverb, TapeEcho};
    let carve = guitar_core::backend::offline::factory_preset("Presence Carve")
        .and_then(|p| p.pedals.into_iter().next())
        .ok_or("Presence Carve is missing")?
        .description;
    let dry = dry_samples();
    let muted = muted_picks(&dry);
    let mix = SpringReverbParams::default().mix;
    let room = || {
        Reverb(ReverbParams {
            mix,
            ..Default::default()
        })
    };
    // Drip is the only changed knob between these two takes. No wet output
    // normalization: compare their attacks at the same level as the dry DI.
    let spring = |drip| {
        SpringReverb(SpringReverbParams {
            drip,
            ..Default::default()
        })
    };
    for (name, input, pedal) in [
        ("dry", &dry, None),
        ("presence_carve", &dry, Some(carve)),
        ("fuzz", &dry, Some(Fuzz(Default::default()))),
        (
            "envelope_filter",
            &dry,
            Some(EnvelopeFilter(Default::default())),
        ),
        (
            "harmonic_tremolo",
            &dry,
            Some(HarmonicTremolo(Default::default())),
        ),
        ("tape_echo", &dry, Some(TapeEcho(Default::default()))),
        (
            "spring_reverb",
            &dry,
            Some(SpringReverb(Default::default())),
        ),
        ("room_reference", &dry, Some(room())),
        ("muted_dry", &muted, None),
        ("muted_room", &muted, Some(room())),
        ("muted_drip_off", &muted, Some(spring(0.0))),
        ("muted_drip_full", &muted, Some(spring(1.0))),
    ] {
        let mut chain =
            PedalChain::from_description(pedal.into_iter().map(PedalInstance::new).collect());
        let mut samples = input.clone();
        for block in samples.chunks_mut(BLOCK_FRAMES) {
            chain.process_block(block);
        }

        let path = dir.join(format!("{name}.wav"));
        write_wav(&path, &samples).map_err(|e| format!("{}: {e}", path.display()))?;
        let (rms, peak) = levels(&samples);
        let (tail_rms, tail_peak) = levels(&samples[PLAY_FRAMES..]);
        println!(
            "{}: RMS {rms:.6} FS, peak {peak:.6} FS; tail RMS {tail_rms:.6} FS, peak {tail_peak:.6} FS",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_fixture_keeps_attacks_and_silences_between_splashes() {
        let dry = dry_samples();
        let muted = muted_picks(&dry);
        let rate = RENDER_RATE as usize;
        for start in [0, 3 * rate / 4, 3 * rate / 2] {
            assert_eq!(
                &muted[start..start + rate / 100],
                &dry[start..start + rate / 100]
            );
            assert!(muted[start..start + rate / 100].iter().any(|&s| s != 0));
            assert!(
                muted[start + 3 * rate / 50..start + 3 * rate / 4]
                    .iter()
                    .all(|&s| s == 0)
            );
        }
        assert!(muted[PLAY_FRAMES..].iter().all(|&s| s == 0));
    }

    #[test]
    fn dry_fixture_preserves_dynamics_and_has_an_exactly_silent_tail() {
        let dry = dry_samples();
        assert_eq!(dry.len(), PLAY_FRAMES + TAIL_FRAMES);
        assert_eq!(levels(&dry).1, 0.5);
        assert_eq!(levels(&dry[PLAY_FRAMES..]), (0.0, 0.0));
        let quarter = RENDER_RATE as usize / 4;
        assert!(levels(&dry[3 * quarter..5 * quarter]).0 > levels(&dry[..2 * quarter]).0);
    }
}
