//! End-to-end timing checks on the real tab panel and transport.

use super::tests::four_bar_score;
use super::*;

#[test]
fn practice_timing_trims_oversized_restored_settings_before_review() {
    use crate::shared::practice_timing::{NoteAttempt, TimingRun, TimingTake};
    use crate::shared::settings::PracticeRecord;
    let mut settings = AppSettings::default();
    let mut take = TimingTake::default();
    take.record(NoteAttempt {
        offset_ms: Some(-12),
        ..Default::default()
    });
    for n in 0..16 {
        let mut record = PracticeRecord {
            runs: 3,
            last_run_unix: n,
            ..Default::default()
        };
        record.best_accuracy.insert("Guitar".into(), 0.75);
        record.timing.push(TimingRun {
            number: 3,
            track: 0,
            track_name: "Guitar".into(),
            focus: None,
            take: take.clone(),
        });
        settings.practice_log.insert(n.to_string(), record);
    }
    let mut restored: AppSettings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    let mut panel = TabPlayerPanel::new(SongPlayer::new(), &restored);
    panel.poll_batch_transcription(&mut restored); // First frame, even without opening Tabs.
    assert_eq!(restored.practice_log.len(), 16);
    for n in 0..16 {
        let r = &restored.practice_log[&n.to_string()];
        assert_eq!((r.runs, r.last_run_unix, r.best_accuracy["Guitar"]), (3, n, 0.75));
        assert_eq!(r.timing.is_empty(), n < 4);
    }
}

#[test]
fn practice_timing_history_round_trips_short_runs_without_mixing_tracks() {
    use crate::frontend::lib::practice::NoteKey;
    use crate::shared::practice_timing::NoteAttempt;

    // A4 on beat two (0.5 s); the second, identically named track calls
    // for a dead note at the same location. Drive the real panel in frames.
    let mut score = four_bar_score();
    let beat = &mut score.tracks[0].bars[0].voices[0][0];
    beat.start = 960;
    beat.duration = 960;
    beat.value = 4;
    beat.notes[0].string = 1;
    beat.notes[0].fret = 5;
    let mut chugs = score.tracks[0].clone();
    chugs.bars[0].voices[0][0].notes[0].dead = true;
    score.tracks.push(chugs);
    let timeline = Arc::new(Timeline::build(&score));
    let player = SongPlayer::new();
    player.set_song(timeline.clone(), timeline.channel_setup(&score), 2);
    let mut settings = AppSettings::default();
    let mut panel = TabPlayerPanel::new(player.clone(), &settings);
    panel.tab = Some(LoadedTab {
        path: "timing.gp5".into(),
        score: Arc::new(score),
        timeline,
    });
    panel.muted = vec![false; 2];
    panel.soloed = vec![false; 2];
    panel.set_practice(true, &mut settings);
    let play_second = |panel: &mut TabPlayerPanel, offset: Option<i16>| {
        for frame in 0..60 {
            let mut input = [0.0; 800];
            if let Some(ms) = offset {
                for (i, sample) in input.iter_mut().enumerate() {
                    let t = (frame * 800 + i) as f32 / 48_000.0 - (0.5 + f32::from(ms) / 1000.0);
                    if t >= 0.0 {
                        let phase = std::f32::consts::TAU * 440.0 * t;
                        *sample = 0.3 * (-3.0 * t).exp() * (phase.sin() + 0.5 * (2.0 * phase).sin());
                    }
                }
            }
            player.try_render(&mut [0.0; 800]);
            panel.feed_input(&input, 0.0);
        }
    };
    let key = NoteKey {
        bar: 0,
        voice: 0,
        beat: 0,
        note: 0,
    };
    panel.toggle_play(&mut settings);
    play_second(&mut panel, Some(40));
    let late = panel.practice.as_ref().unwrap().2.timing_marks()[&key];
    panel.toggle_play(&mut settings); // Pause saves the first take.
    panel.feed_input(&[], 0.0);
    player.seek(0.0);
    panel.toggle_play(&mut settings);
    play_second(&mut panel, Some(-40));
    let early = panel.practice.as_ref().unwrap().2.timing_marks()[&key];
    panel.select_track(1, &mut settings); // Switch while playing.
    player.seek(0.0);
    play_second(&mut panel, None);
    player.pause();
    panel.poll_batch_transcription(&mut settings); // Natural/off-page stop path.
    panel.set_practice(false, &mut settings); // Must not save the same take twice.

    let restored: AppSettings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    let record = &restored.practice_log["timing.gp5"];
    assert_eq!(record.runs, 3);
    assert!(early < 0 && late > 0);
    let details = |track| {
        record
            .timing
            .for_track(track, "Guitar")
            .map(|r| {
                assert_eq!((r.take.summary.judged, r.take.attempts.len()), (1, 1));
                (r.number, r.take.attempts[0])
            })
            .collect::<Vec<_>>()
    };
    let attempt = |offset_ms, rhythm_only| NoteAttempt {
        bar: 0,
        voice: 0,
        beat: 0,
        note: 0,
        offset_ms,
        rhythm_only,
        ..Default::default()
    };
    assert_eq!(
        details(0),
        vec![(2, attempt(Some(early), false)), (1, attempt(Some(late), false))]
    );
    assert_eq!(details(1), vec![(3, attempt(None, true))]);
}

#[test]
fn practice_timing_trainer_waits_for_the_last_pick_not_just_the_wrap_counter() {
    use crate::shared::tab::model::{TabBeat, TabNote};
    // The last pick arrives after the wrap. Compare a hit, silence, and a
    // genuine pick that misses a tighter goal: only the hit may speed up.
    for (play_tail, tolerance_ms, timing_misses) in [(false, 120.0, 0), (true, 120.0, 0), (true, 30.0, 1)] {
        let mut score = four_bar_score();
        score.bars.truncate(1);
        let track = &mut score.tracks[0];
        track.bars.truncate(1);
        let beat = |start, duration, fret| TabBeat {
            start,
            duration,
            value: 16,
            notes: vec![TabNote {
                string: 1,
                fret,
                velocity: 90,
                ..Default::default()
            }],
            ..Default::default()
        };
        // A4 at 0.25 s; E4 just 10.4 ms before the two-second wrap.
        track.bars[0].voices = vec![vec![beat(480, 240, 5), beat(3820, 20, 0)]];
        let timeline = Arc::new(Timeline::build(&score));
        let player = SongPlayer::new();
        player.set_song(timeline.clone(), timeline.channel_setup(&score), 1);
        let mut settings = AppSettings::default();
        settings.practice.tolerance_ms = tolerance_ms;
        let mut panel = TabPlayerPanel::new(player.clone(), &settings);
        panel.tab = Some(LoadedTab {
            path: "trainer.gp5".into(),
            score: Arc::new(score),
            timeline,
        });
        panel.muted = vec![false];
        panel.soloed = vec![false];
        panel.loop_bars(0, 0);
        panel.set_practice(true, &mut settings);
        panel.practice_loop.trainer = true;
        panel.practice_loop.target_speed = 1.2;
        player.play();
        for frame in 0..114 {
            let mut input = [0.0; 1024];
            for (i, sample) in input.iter_mut().enumerate() {
                let t = (frame * 1024 + i) as f64 / 48_000.0;
                for (arrival, hz) in [(0.25 + 0.075, 440.0), (3820.0 / 1920.0 + 0.075 + 0.04, 329.63)] {
                    let dt = t - arrival;
                    if (0.0..0.16).contains(&dt) && (arrival < 1.0 || play_tail) {
                        let phase = std::f64::consts::TAU * hz * dt;
                        *sample = (0.3 * (-3.0 * dt).exp() * (phase.sin() + 0.5 * (2.0 * phase).sin())) as f32;
                    }
                }
            }
            player.try_render(&mut [0.0; 1024]);
            panel.feed_input(&input, 0.075);
            if player.status().loop_passes() == 1 && (frame + 1) * 1024 < 107_000 {
                assert_eq!(panel.speed, 1.0, "still waiting for the last note");
            }
        }
        assert_eq!(panel.practice_loop.passes_seen, 1);
        let earns_step = play_tail && timing_misses == 0;
        assert_eq!(panel.practice_loop.good_passes, u32::from(earns_step));
        assert_eq!(panel.speed, if earns_step { 1.05 } else { 1.0 });
        let summary = panel.practice.as_ref().unwrap().2.last_pass_timing().unwrap();
        assert_eq!((summary.matched, summary.judged, summary.timing_misses), (1 + u64::from(earns_step), 2, timing_misses));
    }
}
