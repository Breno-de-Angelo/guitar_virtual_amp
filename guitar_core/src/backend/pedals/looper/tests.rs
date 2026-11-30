use super::*;
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Rig {
    pub(super) params: LooperParams,
    dsp: Looper,
}

impl Rig {
    pub(super) fn new(rate: u32) -> Self {
        let mut params = LooperParams::default();
        params.prepare_live(rate, 120.0, 4).unwrap();
        let dsp = Looper::new(params.clone(), true);
        Self { params, dsp }
    }
    pub(super) fn send(&mut self) {
        assert!(
            self.dsp
                .update_in_place(&PedalDescription::Looper(self.params.clone()))
        );
    }
    pub(super) fn session(&self) -> LooperSession {
        self.params.session.clone().unwrap()
    }
    fn status(&self) -> LooperStatus {
        self.session().status()
    }
    pub(super) fn command(&mut self, cmd: Cmd) {
        self.params.set_transport(cmd);
        self.send();
    }
    fn feed(&mut self, data: &[i16]) -> Vec<i16> {
        data.iter().map(|&x| self.dsp.apply_effect(x)).collect()
    }
    fn silence(&mut self, n: usize) -> Vec<i16> {
        (0..n).map(|_| self.dsp.apply_effect(0)).collect()
    }
    pub(super) fn base(&mut self, data: &[i16]) {
        self.command(Cmd::Record);
        assert_eq!(self.feed(data), data);
        self.command(Cmd::Play);
    }
    fn dub(&mut self, data: &[i16]) {
        self.command(Cmd::Overdub);
        self.feed(data);
        self.command(Cmd::Play);
    }
    fn restart(&mut self) {
        self.command(Cmd::Stop);
        self.command(Cmd::Play);
    }
    fn undo(&mut self) {
        self.params.undo();
        self.send();
    }
    fn redo(&mut self) {
        self.params.redo();
        self.send();
    }
}

#[test]
fn playhead_reports_exact_phase_through_uneven_blocks_wrap_and_speed_changes() {
    const LEN: usize = 991;
    let mut r = Rig::new(1000);
    let input: Vec<i16> = (0..LEN).map(|i| (i * 17 % 4000) as i16).collect();
    r.base(&input);
    let sizes = [1, 7, 31, 127, 256, 53];
    let mut checks = 0;
    let mut max_delta = 0;
    for reverse in [false, true] {
        for half in [false, true] {
            for overdub in [false, true] {
                if overdub && (reverse || half) {
                    continue;
                }
                r.params.reverse = reverse;
                r.params.half_speed = half;
                r.restart();
                if overdub {
                    r.command(Cmd::Overdub);
                }
                let mut elapsed = 0_usize;
                for &n in sizes.iter().cycle().take(64) {
                    r.dsp.process_block(&mut [0; 256][..n]);
                    elapsed += n;
                    let distance = elapsed * if half { 1 } else { 2 };
                    let expected = if reverse {
                        ((2 * (LEN - 1)) as isize - distance as isize)
                            .rem_euclid((2 * LEN) as isize) as usize
                    } else {
                        distance % (2 * LEN)
                    };
                    let observed = r.status().phase;
                    max_delta = max_delta.max(observed.abs_diff(expected));
                    assert_eq!(
                        observed, expected,
                        "half={half}, reverse={reverse}, overdub={overdub}, elapsed={elapsed}"
                    );
                    checks += 1;
                }
            }
        }
    }
    println!(
        "Playhead: {checks} block boundaries on a {LEN}-frame loop, maximum error {max_delta} half-frames"
    );
}

#[test]
fn tiny_loops_keep_order_monitor_dry_and_replace_instead_of_appending() {
    let mut r = Rig::new(1000);
    let base = [100, 200, -300, 400];
    r.base(&base);
    assert_eq!(r.silence(4), base);
    assert_eq!(r.feed(&[1, -2, 3, -4]), [101, 198, -297, 396]);
    r.command(Cmd::Stop);
    assert_eq!(r.feed(&[-555]), [-555]);
    r.base(&[-99, 88]);
    assert_eq!(r.silence(4), [-99, 88, -99, 88]);
    r.command(Cmd::Clear);
    let s = r.status();
    assert_eq!(
        (s.command, s.length_samples, s.layers, s.redo_layers),
        (Cmd::Idle, 0, 0, 0)
    );
    r.command(Cmd::Play);
    assert_eq!(r.dsp.apply_effect(555), 555);
}

#[test]
fn gains_saturation_and_repeated_undo_redo_are_nondestructive() {
    let mut r = Rig::new(1000);
    // Repeated passes can exceed even i32 headroom on a one-frame loop.
    r.base(&[0]);
    r.command(Cmd::Overdub);
    for sample in [i16::MAX, -i16::MAX] {
        for _ in 0..65_539 {
            r.dsp.apply_effect(sample);
        }
    }
    r.command(Cmd::Play);
    assert_eq!(r.silence(1), [0]);
    let base = [30_000, -30_000, 12_000, -12_000];
    r.base(&base);
    r.dub(&[30_000, -30_000, 28_000, -28_000]);
    let clipped = [i16::MAX, i16::MIN, i16::MAX, i16::MIN];
    assert_eq!(r.silence(4), clipped);
    // Dry participates before the final clamp too.
    assert_eq!(r.feed(&[-30_000, 30_000, -28_000, 28_000]), base);
    r.dub(&[-30_000, 30_000, -28_000, 28_000]);
    assert_eq!(r.silence(4), base);
    for _ in 0..3 {
        r.undo();
        assert_eq!(r.silence(4), clipped);
        r.send();
        assert_eq!(r.status().layers, 2, "chain resend must not replay undo");
        r.undo();
        assert_eq!(r.silence(4), base);
        r.redo();
        assert_eq!(r.silence(4), clipped);
        r.redo();
        assert_eq!(r.silence(4), base);
    }
    r.params.levels = [0.5, 0.25, 0.0, 1.0];
    r.send();
    assert_eq!(r.silence(4), [22_500, -22_500, 13_000, -13_000]);
    r.params.muted[0] = true; // remove and restore just the base, without moving the other layers
    r.send();
    assert_eq!(r.silence(4), [7500, -7500, 7000, -7000]);
    r.params.muted[0] = false;
    r.send();
    assert_eq!(r.silence(4), [22_500, -22_500, 13_000, -13_000]);
    r.params.levels = [0.0, 0.0, 0.5, 1.0];
    r.send();
    assert_eq!(r.silence(4), [-15_000, 15_000, -14_000, 14_000]);
}

#[test]
fn partial_wrap_repeated_passes_and_branch_after_undo_dont_read_stale_cells() {
    let mut r = Rig::new(1000);
    r.base(&[10, 20, 30, 40]);
    r.dub(&[999; 4]);
    r.undo();
    assert!(r.status().can_redo());
    r.silence(3);
    r.dub(&[1, 2]); // positions 3 and 0 across the wrap
    assert!(!r.status().can_redo());
    r.redo();
    assert_eq!(r.status().issue, Some(LooperIssue::NoRedo));
    r.restart();
    assert_eq!(r.silence(4), [12, 20, 30, 41]);
    r.dub(&[30_000; 9]); // one punch spans two full passes plus one sample
    r.params.levels = [0.0, 0.0, 0.25, 1.0];
    r.send();
    r.restart();
    assert_eq!(r.silence(4), [22_500, 15_000, 15_000, 15_000]);
    r.params.levels = [1.0; 4];
    r.send();
    r.dub(&[-30_000; 4]);
    assert_eq!(r.status().layers, LOOPER_LAYERS);
    assert!(!r.status().can_overdub());
    r.command(Cmd::Overdub);
    assert_eq!(r.status().issue, Some(LooperIssue::Full));
    assert_eq!(r.status().command, Cmd::Play);
    r.command(Cmd::Clear);
    r.base(&[7, 8]);
    assert_eq!(r.silence(2), [7, 8]);
}

#[test]
fn whole_bars_capture_the_start_clock_and_auto_play_on_the_exact_sample() {
    for (rate, bpm, beats, bars, n) in [
        (1001, 105.0, 7, 1, 4004),
        (1000, 120.0, 3, 2, 3000),
        (441, 100.0, 4, 4, 4234),
    ] {
        let mut r = Rig::new(rate);
        r.params.max_loop_seconds = 0.005; // deliberately much shorter than a bar
        r.params.bars = bars;
        r.params.prepare_live(rate, bpm, beats).unwrap();
        r.command(Cmd::Record);
        assert_eq!(r.status().target_samples, n);
        assert_eq!(r.dsp.apply_effect(-777), -777);
        r.params.prepare_live(rate, bpm * 2.0, 2).unwrap();
        r.params.bars = 0;
        r.send();
        r.command(Cmd::Play);
        assert_eq!(r.status().issue, Some(LooperIssue::FixedInProgress));
        for _ in 1..n - 1 {
            r.dsp.apply_effect(999);
        }
        let s = r.status();
        assert_eq!(
            (
                s.command,
                s.length_samples,
                s.sample_rate,
                s.bpm,
                s.beats_per_bar,
                s.bars
            ),
            (Cmd::Record, n - 1, rate, bpm, beats, bars)
        );
        assert_eq!(r.dsp.apply_effect(123), 123); // still monitors the final recorded frame
        assert_eq!(
            (
                r.status().command,
                r.status().length_samples,
                r.status().layers
            ),
            (Cmd::Play, n, 1)
        );
        assert_eq!(
            r.dsp.apply_effect(31),
            31,
            "next frame is faded frame zero + dry"
        );
    }
}

#[test]
fn oversize_bars_preserve_loop_and_sixty_seconds_is_the_hard_limit() {
    let mut r = Rig::new(10);
    r.base(&[1, 2, 3]);
    r.params.bars = 4;
    r.params.prepare_live(10, 30.0, 16).unwrap();
    r.command(Cmd::Record);
    assert_eq!(r.status().issue, Some(LooperIssue::TooLong));
    assert_eq!(r.silence(3), [1, 2, 3]);
    r.params.prepare_live(10, 120.0, 0).unwrap();
    r.command(Cmd::Record);
    assert_eq!(r.status().issue, Some(LooperIssue::Meter));
    assert_eq!(r.silence(3), [1, 2, 3]);
    r.params.bars = 0;
    r.params.max_loop_seconds = 1000.0;
    r.command(Cmd::Record);
    assert_eq!(r.status().target_samples, 600);
    r.silence(600);
    assert_eq!(
        (r.status().length_samples, r.status().command),
        (600, Cmd::Play)
    );
    // Raw command is still Record. Old chain descriptions don't restart it;
    // a new Record button edge *does*, and the effective command drives cycling.
    r.send();
    assert_eq!(r.status().command, Cmd::Play);
    r.command(Cmd::Record);
    assert_eq!(
        (r.status().command, r.status().length_samples),
        (Cmd::Record, 0)
    );
}

#[test]
fn playback_direction_interpolation_and_explicit_unsupported_punch() {
    let mut r = Rig::new(1000);
    r.base(&[0, 100, 200, 300]);
    r.params.half_speed = true;
    r.send();
    assert_eq!(r.silence(8), [0, 50, 100, 150, 200, 250, 300, 150]);
    r.params.reverse = true;
    r.send();
    r.restart();
    assert_eq!(r.silence(8), [300, 250, 200, 150, 100, 50, 0, 150]);
    assert!(!r.status().can_overdub());
    r.command(Cmd::Overdub);
    assert_eq!(
        (r.status().command, r.status().issue),
        (Cmd::Play, Some(LooperIssue::OverdubMode))
    );
    assert_eq!(r.silence(1), [300]); // now on a fractional reverse phase
    r.params.half_speed = false;
    r.send();
    assert_eq!(r.silence(2), [200, 100]);
    r.restart();
    assert_eq!(r.silence(4), [300, 200, 100, 0]);
    r.params.reverse = false;
    r.send();
    r.restart();
    r.command(Cmd::Overdub);
    r.feed(&[7]);
    r.params.reverse = true;
    r.send();
    assert_eq!(r.status().command, Cmd::Play);
    r.restart();
    assert_eq!(r.silence(4), [300, 200, 100, 7]);
}

#[test]
fn next_bar_cancel_or_clock_change_keeps_the_previous_loop_even_when_the_bank_grows() {
    use crate::backend::pedals::pedal::PedalChain;
    let mut p = LooperParams {
        max_loop_seconds: 0.004,
        timing: (1000, 120.0, 4),
        ..Default::default()
    };
    let board = |p: &LooperParams| {
        vec![crate::shared::pedals::PedalInstance::new(
            PedalDescription::Looper(p.clone()),
        )]
    };
    p.press_transport(Cmd::Record).unwrap();
    let mut chain = PedalChain::from_live_description(board(&p));
    chain.process_block(&mut [10, 20, 30, 40]);
    let original = p.current_session().unwrap().clone();
    p.bars = 1;
    p.next_bar = true;
    for cancel in [true, false] {
        p.press_transport(Cmd::Record).unwrap();
        assert_ne!(p.session.as_ref(), Some(&original)); // the armed take is much longer
        chain.apply_description(board(&p));
        let mut preroll = [0; 4];
        chain.process_block(&mut preroll);
        assert_eq!(preroll, [10, 20, 30, 40]);
        assert!(p.current_session().unwrap().status().armed);
        if cancel {
            p.press_transport(Cmd::Stop).unwrap();
            chain.apply_description(board(&p));
            chain.downbeat(crate::backend::pedals::pedal::Downbeat {
                rate: 1000,
                bpm: 120.0,
                beats: 4,
                residual: 0.0,
            });
        } else {
            chain.downbeat(crate::backend::pedals::pedal::Downbeat {
                rate: 1000,
                bpm: 121.0,
                beats: 4,
                residual: 0.0,
            });
            assert_eq!(original.status().issue, Some(LooperIssue::ClockChanged));
        }
        assert!(!original.status().armed);
        let mut old = [0; 4];
        chain.process_block(&mut old);
        assert_eq!(old, preroll);
    }
    p.press_transport(Cmd::Record).unwrap();
    chain.apply_description(board(&p));
    chain.downbeat(crate::backend::pedals::pedal::Downbeat {
        rate: 1000,
        bpm: 120.0,
        beats: 4,
        residual: 0.0,
    });
    chain.process_block(&mut [456; 2000]);
    let s = p.current_session().unwrap().status();
    assert_eq!(
        (s.command, s.length_samples, s.layers, s.armed),
        (Cmd::Play, 2000, 1, false)
    );
    let mut recorded = [0; 16];
    chain.process_block(&mut recorded);
    assert_eq!(recorded[10], 456);
    p.press_transport(Cmd::Stop).unwrap();
    chain.apply_description(board(&p));
    assert_eq!(chain.process_sample(-321), -321);
}

#[test]
fn past_board_snapshots_do_not_replay_a_record_or_undo_edge() {
    let mut r = Rig::new(1000);
    r.command(Cmd::Record);
    let old_record = r.params.clone();
    r.feed(&[10, 20]);
    r.command(Cmd::Play);
    r.dub(&[100, -100]);
    r.undo();
    let old_undo = r.params.clone();
    r.redo();
    for old in [old_record, old_undo] {
        r.params = old;
        r.send();
        assert_eq!(r.silence(2), [110, -80]);
    }
    r.undo(); // a new press from a stale UI snapshot must still work
    assert_eq!(r.silence(2), [10, 20]);
}

#[test]
fn bipolar_fixture_reduces_seam_jump_and_adjacent_slopes_without_shortening() {
    const N: usize = 1000;
    let mut r = Rig::new(10_000);
    let raw: Vec<_> = (0..N)
        .map(|i| if i < N / 2 { 30_000 } else { -30_000 })
        .collect();
    r.base(&raw);
    let output = r.silence(2 * N);
    let jump = |a: i16, b: i16| (i32::from(a) - i32::from(b)).abs();
    assert_eq!(jump(raw[N - 1], raw[0]), 60_000);
    assert_eq!(jump(output[N - 1], output[N]), 0);
    assert!(
        output[N - 41..N + 41]
            .windows(2)
            .all(|p| jump(p[0], p[1]) <= 750)
    );
    assert_eq!(output[40], 30_000);
    assert_eq!(output[N - 41], -30_000);
    assert_eq!(output[..N], output[N..]);
    assert_eq!(r.status().length_samples, N);
}

#[test]
fn old_presets_are_cheap_and_runtime_audio_and_edges_never_roundtrip() {
    let old: LooperParams =
        serde_json::from_str(r#"{"max_loop_seconds":12.0,"command":"Stop"}"#).unwrap();
    assert!(old.session.is_none());
    assert!(!old.next_bar);
    assert_eq!(old.levels, [1.0; 4]);
    assert_eq!(
        (old.bars, old.reverse, old.half_speed, old.command),
        (0, false, false, Cmd::Stop)
    );
    let mut r = Rig::new(1000);
    r.base(&[32001, -31999]);
    r.undo();
    r.params.bars = 2;
    r.params.half_speed = true;
    r.params.reverse = true;
    r.params.levels = [0.5, 0.25, 0.75, 1.0];
    r.params.muted[2] = true;
    r.params.next_bar = true;
    let json = serde_json::to_value(&r.params).unwrap();
    for name in [
        "command",
        "session",
        "timing",
        "transport_id",
        "edit",
        "samples",
    ] {
        assert!(json.get(name).is_none());
    }
    let restored: LooperParams = serde_json::from_value(json).unwrap();
    assert!(restored.session.is_none());
    assert_eq!(restored, r.params); // every saved mix/length/export preference
    assert_eq!(restored.command, Cmd::Idle);
    assert_eq!((restored.edit.0, restored.transport_id), (0, 0));
    assert_eq!(
        (
            restored.bars,
            restored.reverse,
            restored.half_speed,
            restored.levels
        ),
        (2, true, true, r.params.levels)
    );
}

#[test]
fn wav_roundtrips_actual_rate_both_depths_and_refuses_busy_empty_or_existing() {
    let mut r = Rig::new(2205);
    let path = std::env::temp_dir().join(format!(
        "looper-{}-{}.wav",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let session = r.session();
    assert!(session.export_wav(&path, 16).is_err());
    assert!(!path.exists());
    r.command(Cmd::Record);
    r.feed(&[i16::MIN, 10_000, -4000, i16::MAX]);
    assert!(session.export_wav(&path, 16).is_err());
    assert!(!path.exists());
    r.command(Cmd::Play);
    r.command(Cmd::Overdub);
    assert!(session.export_wav(&path, 24).is_err());
    assert!(!path.exists());
    r.feed(&[-200, 1000, 500, 1000]);
    r.command(Cmd::Play);
    r.params.levels[1] = 0.5;
    r.params.half_speed = true;
    r.params.reverse = true;
    r.send();
    r.restart();
    let expected = r.silence(8);
    assert!(expected.contains(&i16::MIN));
    assert!(expected.contains(&i16::MAX));
    assert!(session.export_wav(&path, 32).is_err());
    assert!(!path.exists());
    for bits in [16, 24] {
        session.export_wav(&path, bits).unwrap();
        let mut wav = hound::WavReader::open(&path).unwrap();
        let spec = wav.spec();
        assert_eq!(
            (
                spec.sample_rate,
                spec.channels,
                spec.bits_per_sample,
                spec.sample_format
            ),
            (2205, 1, bits, hound::SampleFormat::Int)
        );
        let actual: Vec<_> = wav.samples::<i32>().map(Result::unwrap).collect();
        if bits == 16 {
            assert_eq!(
                actual,
                expected.iter().map(|&s| i32::from(s)).collect::<Vec<_>>()
            );
        } else {
            // Mixed source samples [-32868, 10500, -3750, 33267], in reverse
            // with interpolated half steps, independently quantized to PCM24.
            let wet: [f64; 8] = [
                33267.0, 14758.5, -3750.0, 3375.0, 10500.0, -11184.0, -32868.0, 199.5,
            ];
            assert_eq!(
                actual,
                wet.map(|v| (v * 256.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32)
            );
            assert_eq!(actual[1] & 255, 128, "half a PCM16 unit survives");
        }
        drop(wav);
        let before = fs::read(&path).unwrap();
        assert!(session.export_wav(&path, bits).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(&path).unwrap();
    }
}
