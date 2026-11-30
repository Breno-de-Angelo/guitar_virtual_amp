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
