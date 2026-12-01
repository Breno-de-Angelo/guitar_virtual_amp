//! Panel-level regressions: use the real frame clock and the same two audio
//! paths as the app. No device, SoundFont, user settings or files required.
use super::*;
use crate::backend::capture::{AudioSetup, OfflineOutput};
use crate::frontend::lib::practice::drums::DrumLane;
use crate::shared::tab::model::{MasterBar, ScoreTrack, TabBeat, TabNote, TrackBar};

fn prepared(
    kit: bool,
    cancel: bool,
) -> (
    TabPlayerPanel,
    AudioSetup,
    crossbeam::channel::Receiver<i16>,
    OfflineOutput,
) {
    let mut settings = AppSettings::default();
    settings.practice.input.reduce_bleed = cancel;
    settings.practice.tolerance_ms = 60.0;
    let beats = (0..4)
        .map(|i| TabBeat {
            start: i * 960,
            duration: 960,
            value: 4,
            notes: vec![TabNote {
                string: 4,
                fret: if kit { [36, 38, 42, 38][i as usize] } else { 0 },
                velocity: 100,
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    let mut track = ScoreTrack {
        name: if kit { "Kit" } else { "Bass" }.into(),
        program: 33,
        percussion: kit,
        tuning: if kit {
            vec![0; 6]
        } else {
            vec![43, 38, 33, 28]
        },
        bars: vec![TrackBar {
            voices: vec![beats],
        }],
        ..Default::default()
    };
    if kit {
        track.bars[0].voices[0][0].notes.push(TabNote {
            string: 2,
            fret: 42,
            velocity: 100,
            ..Default::default()
        });
    }
    let score = Arc::new(Score {
        initial_tempo: 120.0,
        bars: vec![MasterBar {
            numerator: 4,
            denominator: 4,
            ..Default::default()
        }],
        tracks: vec![track],
        ..Default::default()
    });
    let timeline = Arc::new(Timeline::build(&score));
    let (tx, rx) = bounded(4096);
    let setup = AudioSetup::without_audio(tx);
    let out = OfflineOutput::new(&setup, vec![]);
    let player = setup.song_player.clone();
    player.set_song(timeline.clone(), timeline.channel_setup(&score), 1);
    let mut panel = TabPlayerPanel::new(player, &settings);
    panel.tab = Some(LoadedTab {
        score,
        timeline,
        path: PathBuf::from("fixture.gp5"),
    });
    panel.muted = vec![false];
    panel.soloed = vec![false];
    panel.set_practice(true, &mut settings);
    panel.feed_input(&[], 0.0); // arm tap before the first output callback
    (panel, setup, rx, out)
}

#[test]
fn practice_input_panel_uses_selected_scorer_and_restores_drum_monitor() {
    let (mut bass, _, _, _) = prepared(false, false);
    assert!(bass.practice.as_ref().unwrap().2.bass);
    let mut prefs = bass.practice_prefs.clone();
    prefs.input.bass_register = false;
    bass.set_practice_prefs(&prefs);
    bass.feed_input(&[], 0.0);
    assert!(!bass.practice.as_ref().unwrap().2.bass);

    let (mut kit, _, _, _) = prepared(true, false);
    assert_eq!(kit.track_enabled(), [false]);
    assert_eq!(
        kit.practice.as_ref().unwrap().2.drum_lanes(),
        [DrumLane::Kick, DrumLane::Snare, DrumLane::Hat]
    );
    assert_eq!(
        kit.practice.as_ref().unwrap().2.next_drum_lanes(0.0),
        Some(vec![DrumLane::Kick, DrumLane::Hat])
    );
    assert_eq!(
        kit.practice.as_ref().unwrap().2.next_drum_lanes(0.01),
        Some(vec![DrumLane::Snare])
    );
    assert_eq!(kit.practice.as_ref().unwrap().2.next_drum_lanes(2.0), None);
    let mut prefs = kit.practice_prefs.clone();
    prefs.input.drum_hits = false;
    kit.set_practice_prefs(&prefs);
    assert_eq!(
        kit.sent_tracks.0,
        [true],
        "Settings also unmutes the live player"
    );
    kit.feed_input(&[], 0.0);
    assert_eq!(
        kit.track_enabled(),
        [true],
        "no invisible drum scorer mutes the synth"
    );
    assert_eq!(kit.practice.as_ref().unwrap().2.beat_count(), 0);
}

#[test]
fn practice_input_playback_reference_removes_a_false_bass_hit_but_not_the_player() {
    use crate::frontend::lib::practice::NoteKey;
    const RATE: usize = 48_000;
    const LAG: usize = 961;
    let e1 = |i: usize, phase: f32| {
        let t = std::f32::consts::TAU * 41.203 * i as f32 / RATE as f32 + phase;
        t.sin() + 0.32 * (2.0 * t).sin() + 0.22 * (3.0 * t).sin()
    };
    let mut rng = 9145u32;
    let backing = Arc::new(DecodedAudio {
        sample_rate: RATE as u32,
        samples: (0..2 * RATE)
            .map(|i| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (rng >> 8) as f32 / 8_388_608.0 - 1.0;
                // A broadband intro lets the filter hear the room. Then the
                // backing itself plays E1 across a missed and a played target.
                if i < RATE * 4 / 5 {
                    0.14 * noise
                } else {
                    0.22 * e1(i, 0.7) + 0.001 * noise
                }
            })
            .collect(),
    });
    let marks = |cancel| {
        let (mut panel, setup, rx, mut out) = prepared(false, cancel);
        setup.controls.set_output_volume(0.8);
        setup
            .song_player
            .set_backing(Some(backing.clone()), SyncMap::default());
        setup.song_player.play();
        for frame in 0..120 {
            for i in frame * 800usize..(frame + 1) * 800 {
                let echo = i
                    .checked_sub(LAG)
                    .map_or(0.0, |k| backing.samples[k] * 0.8 * 0.5);
                let near = if i >= RATE * 3 / 2 + LAG {
                    0.18 * e1(i, 2.1)
                } else {
                    0.0
                };
                setup
                    .input_tx
                    .try_send(((near + echo) * 32767.0) as i16)
                    .unwrap();
            }
            out.render(800);
            let mic: Vec<_> = rx.try_iter().map(|s| s as f32 / 32767.0).collect();
            panel.feed_input(&mic, LAG as f32 / RATE as f32);
        }
        let session = &panel.practice.as_ref().unwrap().2;
        [2, 3].map(|beat| {
            session.marks()[&NoteKey {
                bar: 0,
                voice: 0,
                beat,
                note: 0,
            }]
        })
    };
    assert_eq!(
        marks(false),
        [true, true],
        "uncancelled speaker gives false credit"
    );
    assert_eq!(
        marks(true),
        [false, true],
        "only the live bass should earn credit"
    );
}

#[test]
fn practice_calibration_recovers_mic_timing_without_moving_key_taps() {
    const RATE: usize = 48_000;
    const BATCH: usize = 480;
    const N: usize = 24;
    // After 1.6 s of backing, play twenty mic hits and four J taps. Both
    // arms get identical PCM, including the same acoustic delay and noise.
    for (lag, driver_ms, seed, inverted) in [
        (2327usize, 10.0f32, 0x0aeb3u32, false),
        (6577, 12.0, 0x9d181ce3, true),
    ] {
        let mut rng = seed;
        let random = |r: &mut u32| {
            *r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (*r >> 8) as f32 / 8_388_608.0 - 1.0
        };
        let expected = (0..N)
            .map(|i| (1.6 + 0.30 * i as f64, [12.0, -7.0, 0.0, -18.0, 6.0][i % 5]))
            .collect::<Vec<_>>();
        let sample = |t: f64| (t * RATE as f64).round() as usize;
        let frames = sample(9.2);
        let song: Vec<_> = (0..frames)
            .map(|i| {
                let j = i % (RATE / 4);
                let t = j as f32 / RATE as f32;
                let pitch = [196.0, 246.94, 220.0, 164.81][i / (RATE / 4) % 4];
                (-7.0 * t).exp()
                    * (0.17 * (std::f32::consts::TAU * pitch * t).sin() + 0.14 * random(&mut rng))
            })
            .collect();
        let mut mic = (0..frames)
            .map(|i| {
                let x = |lag| i.checked_sub(lag).map_or(0.0, |k| song[k]);
                let spill = 0.42 * x(lag) + 0.14 * x(lag + 3) - 0.08 * x(lag + 193);
                (if inverted { -spill } else { spill }) + 0.001 * random(&mut rng)
            })
            .collect::<Vec<f32>>();
        let mut taps = Vec::new();
        for (i, &(t, jitter_ms)) in expected.iter().enumerate() {
            let played = t + jitter_ms / 1000.0;
            if i % 6 == 5 {
                taps.push(played);
            } else {
                let start = sample(played) + lag;
                for (n, v) in mic[start..start + 120].iter_mut().enumerate() {
                    *v += 0.45 * (-0.025 * n as f32).exp();
                }
            }
        }
        let audio = Arc::new(DecodedAudio {
            samples: song,
            sample_rate: RATE as u32,
        });
        let run = |apply: bool| {
            let (mut panel, setup, rx, mut out) = prepared(true, true);
            // Exact 0.30 s subdivision at 60 BPM (288 ticks), long enough for
            // all the targets and the delayed final hit. Use the real mixed output.
            let track = ScoreTrack {
                percussion: true,
                tuning: vec![0; 6],
                bars: vec![TrackBar {
                    voices: vec![
                        expected
                            .iter()
                            .map(|&(t, _)| TabBeat {
                                start: (960.0 * t).round() as i64,
                                duration: 288,
                                value: 8,
                                notes: vec![TabNote {
                                    string: 2,
                                    fret: 38,
                                    velocity: 95,
                                    ..Default::default()
                                }],
                                ..Default::default()
                            })
                            .collect(),
                    ],
                }],
                ..Default::default()
            };
            let score = Arc::new(Score {
                initial_tempo: 60.0,
                bars: vec![MasterBar {
                    numerator: 10,
                    denominator: 4,
                    ..Default::default()
                }],
                tracks: vec![track],
                ..Default::default()
            });
            let timeline = Arc::new(Timeline::build(&score));
            setup
                .song_player
                .set_song(timeline.clone(), timeline.channel_setup(&score), 1);
            setup
                .song_player
                .set_backing(Some(audio.clone()), SyncMap::default());
            panel.tab = Some(LoadedTab {
                score,
                timeline,
                path: PathBuf::from("measured-timing.gp5"),
            });
            panel.practice_prefs.tolerance_ms = 30.0;
            panel.feed_input(&[], driver_ms / 1000.0);
            assert!(panel.mic_input.calibration(driver_ms / 1000.0).is_none());
            setup.song_player.play();
            let mut key = 0;
            let mut measured = None;
            for (frame, chunk) in mic.chunks_exact(BATCH).enumerate() {
                for &x in chunk {
                    setup.input_tx.try_send((x * 32767.0) as i16).unwrap();
                }
                out.render(BATCH);
                let raw: Vec<_> = rx.try_iter().map(|x| x as f32 / 32767.0).collect();
                panel.feed_input(&raw, driver_ms / 1000.0);
                let now = (frame + 1) as f64 / 100.0;
                while key < taps.len() && taps[key] < now {
                    panel.practice.as_mut().unwrap().2.tap_drum(taps[key]);
                    key += 1;
                }
                if frame == 149 {
                    let (total, extra) = panel
                        .mic_input
                        .calibration(driver_ms / 1000.0)
                        .expect("two independent playback windows agreed");
                    assert_eq!(
                        panel.practice_prefs.extra_latency_ms, 0.0,
                        "no automatic override"
                    );
                    assert!((total - lag as f32 * 1000.0 / RATE as f32).abs() < 0.1);
                    let (_, negative) = panel
                        .mic_input
                        .calibration((total + 11.0) / 1000.0)
                        .unwrap();
                    assert_eq!(negative, -11.0, "a driver may overestimate the round trip");
                    assert!(
                        panel.mic_input.calibration(0.8).is_none(),
                        "never offer an unrepresentable correction"
                    );
                    measured = Some((total, extra));
                    if apply {
                        panel.practice_prefs.extra_latency_ms = extra;
                    }
                }
            }
            let session = &panel.practice.as_ref().unwrap().2;
            let deltas = session
                .drum_results()
                .map(|r| r.delta_ms)
                .collect::<Vec<_>>();
            assert_eq!(deltas.len(), N);
            let mut mic_hits = 0;
            let mut error = 0.0;
            for (i, (delta, (_, truth))) in deltas.iter().zip(&expected).enumerate() {
                if i % 6 == 5 {
                    assert!((delta.unwrap() - truth).abs() < 0.01, "keyboard drift");
                } else if let Some(ms) = delta {
                    mic_hits += 1;
                    error += (ms - truth).abs();
                }
            }
            (
                mic_hits,
                error / f64::from(mic_hits.max(1)),
                measured.unwrap(),
            )
        };
        let (old_hits, old_err, _) = run(false);
        let (new_hits, new_err, (measured, extra)) = run(true);
        let old_mae = if old_hits == 0 {
            "n/a".to_owned()
        } else {
            format!("{old_err:.3}")
        };
        eprintln!(
            "practice calibration seed={seed:#x}, driver={driver_ms:.0}ms, measured={measured:.3}ms, extra={extra:+.0}ms: in-window mic {old_hits}/20 -> {new_hits}/20, matched mic MAE {old_mae} -> {new_err:.3}ms; J 4/4 unchanged"
        );
        assert_eq!(new_hits, 20);
        assert!(old_hits < new_hits && new_err < 1.0);
        if old_hits > 0 {
            assert!(old_err > 20.0);
        }
    }
}

#[test]
fn drum_history_persists_one_rhythm_attempt_per_settled_group() {
    let (mut panel, _setup, _rx, mut out) = prepared(true, false);
    let mut settings = AppSettings::default();
    panel.toggle_play(&mut settings);
    // Kick + hat at 0, an extra in the rest, silence on beat 2, early hat on
    // beat 3. Pause just after beat 4, before its window has settled.
    for frame in 0..151 {
        let mut input = [0.0; 480];
        for sample in [990, 12_000, 46_956] {
            if sample / 480 == frame {
                input[sample % 480] = 0.9;
            }
        }
        out.render(480);
        panel.feed_input(&input, 0.0);
    }
    let session = &panel.practice.as_ref().unwrap().2;
    let card: Vec<_> = session
        .drum_results()
        .map(|hit| hit.delta_ms.map(|ms| ms.round() as i16))
        .collect();
    assert_eq!(card, [Some(21), None, Some(-22)]);
    assert_eq!(panel.practice_counts(), (3, 2));
    assert_eq!(session.extra_drum_strokes(), 1);
    panel.toggle_play(&mut settings); // Pause drains the run.
    panel.set_practice(false, &mut settings); // No duplicate on disable.

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    crate::shared::settings::write_settings_to(&settings, &path).unwrap();
    let restored: AppSettings =
        serde_json::from_reader(std::fs::File::open(path).unwrap()).unwrap();
    let record = restored
        .practice_log
        .get("fixture.gp5")
        .expect("paused drum run saved");
    assert_eq!(record.runs, 1);
    let take = &record.timing.for_track(0, "Kit").next().unwrap().take;
    let s = &take.summary;
    assert_eq!(
        (s.matched, s.judged, s.rhythm_hits, s.rhythm_total),
        (2, 3, 2, 3)
    );
    assert_eq!(take.attempts.len(), card.len());
    for (beat, (a, offset)) in take.attempts.iter().zip(card).enumerate() {
        assert_eq!((a.bar, a.voice, a.beat, a.note), (0, 0, beat as u16, 0));
        assert!(a.rhythm_only);
        assert_eq!((a.offset_ms, a.outside_tolerance_ms), (offset, None));
    }
}

#[test]
fn practice_input_panel_times_mic_and_j_key_and_ignores_held_key_repeats() {
    let (mut panel, setup, rx, mut out) = prepared(true, true);
    let ctx = egui::Context::default();
    let mut prefs = AppSettings::default();
    setup.song_player.play();
    // Real microphone pulse at 20 ms; J at 480 ms, auto-repeat near 1.0 s.
    // A bogus, loud visualizer feed (e.g. a post-chain effect) must not
    // replace the dry paired mic when bleed cancellation is enabled.
    for frame in 0..165 {
        for i in 0..480 {
            let t = frame * 480 + i;
            setup
                .input_tx
                .try_send(if (960..1030).contains(&t) { 6000 } else { 0 })
                .unwrap();
        }
        out.render(480);
        let raw: Vec<_> = rx
            .try_iter()
            .enumerate()
            .map(|(i, _)| if i < 20 && frame % 50 == 0 { 0.7 } else { 0.0 })
            .collect();
        panel.feed_input(&raw, 0.0);
        if frame == 47 || frame == 98 {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: Key::J,
                physical_key: None,
                pressed: true,
                repeat: frame == 98,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| panel.practice_row(ui, &mut prefs));
            });
        }
    }
    let session = &panel.practice.as_ref().unwrap().2;
    let hits: Vec<_> = session.drum_results().map(|h| h.delta_ms).collect();
    assert_eq!(hits.len(), 4);
    assert!((hits[0].unwrap() - 20.0).abs() < 2.0, "mic: {hits:?}");
    assert!((hits[1].unwrap() + 20.0).abs() < 0.1, "J: {hits:?}");
    assert_eq!(&hits[2..], &[None, None]);
    assert_eq!(
        (session.stats().beats_hit, session.stats().beats_judged),
        (2, 4)
    );
    assert_eq!(
        session.stats().notes_hit,
        3,
        "the first stroke colors kick and hat"
    );
    assert_eq!(
        panel.practice_counts(),
        (4, 2),
        "history counts four targets, not five lanes"
    );
}
