//! Real button hit-testing and HTTP framing, not a simulated playback engine.
use super::*;
use crate::spotify::client::offline_tests::Mock;

fn finish(h: &Frame, panel: &mut SpotifyPanel, settings: &mut AppSettings) -> Drawn {
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        let frame = h.draw(panel, settings, vec![]);
        assert!(
            frame.action.is_none(),
            "queueing must not open a tab or transcribe"
        );
        if panel.browse.queue_pending.is_none() {
            return frame;
        }
        assert!(Instant::now() < until, "queue worker never replied");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn enqueue_three_distinct_songs_with_three_clicks_without_interrupting_playback() {
    let h = Frame::new();
    let mock = Mock::signed_in();
    let mut panel = scene("liked");
    panel.client = Some(mock.client.clone());
    let mut settings = AppSettings::default();
    let playback = panel.playback.clone();
    for (id, name) in [
        ("demo2", "Second Window"),
        ("demo3", "West of the Bridge"),
        ("demo4", "Paper Satellites"),
    ] {
        let frame = h.draw(&mut panel, &mut settings, vec![]);
        let title = frame.label(name).unwrap();
        let pos = frame
            .labels
            .iter()
            .filter(|(s, _)| s == "+ Queue")
            .min_by(|(_, a), (_, b)| (a.y - title.y).abs().total_cmp(&(b.y - title.y).abs()))
            .unwrap()
            .1;
        assert!(h.click(&mut panel, &mut settings, pos).action.is_none());
        let held = mock.hold_queue_add(id);
        assert_eq!(panel.browse.queue_pending.as_deref(), Some(id));
        // While the response is held, repaint and click another row. Its
        // disabled button must send nothing; asynchronous POSTs can reorder.
        let pending = h.draw(&mut panel, &mut settings, vec![]);
        assert!(pending.label("Sending…").is_some());
        h.click(&mut panel, &mut settings, pending.label("+ Queue").unwrap());
        mock.idle();
        held.reply(204, "");
        let done = finish(&h, &mut panel, &mut settings);
        assert!(
            done.label(&format!("Added to the Spotify queue: {name}."))
                .is_some()
        );
        h.click(&mut panel, &mut settings, done.label("Added").unwrap());
        assert!(panel.browse.queue_pending.is_none());
        assert_eq!(panel.playback, playback);
        assert!(
            panel.next_poll.is_none(),
            "enqueue is not a transport command"
        );
        mock.idle();
    }
    let (last, at) = panel.browse.queue_receipt.as_mut().unwrap();
    assert_eq!(last, "demo4");
    *at = Instant::now() - Duration::from_secs(3);
    let again = h.draw(&mut panel, &mut settings, vec![]);
    assert!(again.label("Added").is_none());
    assert_eq!(
        again.labels.iter().filter(|(s, _)| s == "+ Queue").count(),
        4
    );
    println!(
        "Three explicitly chosen future tracks: 3 initiating clicks, 3 queue POSTs, 0 extra requests (including play/pause/skip/transfer); 6 extra clicks during pending replies or fresh confirmations caused 0 duplicates."
    );
}

#[test]
fn enqueue_search_result_does_not_start_a_paused_song_or_follow_a_changed_view() {
    let h = Frame::new();
    let mock = Mock::signed_in();
    let mut p = scene("search");
    let mut settings = AppSettings::default();
    assert!(
        h.draw(&mut p, &mut settings, vec![])
            .label("+ Queue")
            .is_none(),
        "an artist is not a queue item"
    );
    p.client = Some(mock.client.clone());
    p.playback.as_mut().unwrap().is_playing = false;
    p.browse.kind = SearchKind::Tracks;
    p.browse.results = Some(SearchResults {
        tracks: vec![track("A1")],
        ..Default::default()
    });
    let frame = h.draw(&mut p, &mut settings, vec![]);
    h.click(&mut p, &mut settings, frame.label("+ Queue").unwrap());
    let held = mock.hold_queue_add("A1");
    // A view change must not forget the outstanding write or relabel its receipt.
    p.browse.reset_results();
    p.browse.kind = SearchKind::Artists;
    held.reply(204, "");
    let frame = finish(&h, &mut p, &mut settings);
    assert!(frame.label("Added to the Spotify queue: A1.").is_some());
    assert!(!p.playback.unwrap().is_playing);
    mock.idle();
}

#[test]
fn enqueue_errors_suggest_safe_recovery_without_switching_devices_or_retrying() {
    let h = Frame::new();
    let mock = Mock::signed_in();
    let mut p = scene("liked");
    p.client = Some(mock.client.clone());
    let mut settings = AppSettings::default();
    for (status, body, needle) in [
        (
            404,
            r#"{"error":{"reason":"NO_ACTIVE_DEVICE","message":"No active device"}}"#,
            "choose one under Devices",
        ),
        (403, r#"{"error":{"reason":"PREMIUM_REQUIRED"}}"#, "Premium"),
        (503, "{}", "Check Up next before trying again"),
    ] {
        let f = h.draw(&mut p, &mut settings, vec![]);
        h.click(&mut p, &mut settings, f.label("+ Queue").unwrap());
        mock.hold_queue_add("demo1").reply(status, body);
        let f = finish(&h, &mut p, &mut settings);
        assert!(
            f.labels.iter().any(|(s, _)| s.contains(needle)),
            "{status}: {:?}",
            f.labels
        );
        assert!(!p.browse.devices_open && p.next_poll.is_none());
        mock.idle();
    }
    // Restricted Connect devices and transfers in progress cannot receive an add.
    p.playback
        .as_mut()
        .unwrap()
        .device
        .as_mut()
        .unwrap()
        .is_restricted = true;
    let f = h.draw(&mut p, &mut settings, vec![]);
    h.click(&mut p, &mut settings, f.label("+ Queue").unwrap());
    assert!(p.browse.queue_pending.is_none());
    p.playback
        .as_mut()
        .unwrap()
        .device
        .as_mut()
        .unwrap()
        .is_restricted = false;
    p.browse.transferring = true;
    let f = h.draw(&mut p, &mut settings, vec![]);
    h.click(&mut p, &mut settings, f.label("+ Queue").unwrap());
    assert!(p.browse.queue_pending.is_none());
    mock.idle();
}
