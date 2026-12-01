use super::*;
use crate::spotify::client::offline_tests::Mock;
use crate::spotify::types::Queue;
use serde_json::json;

fn settle(h: &Frame, p: &mut SpotifyPanel, s: &mut AppSettings) -> Drawn {
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        let f = h.draw(p, s, vec![]);
        assert!(f.action.is_none());
        if !p.loading_tracks {
            return f;
        }
        assert!(Instant::now() < end, "worker did not deliver the queue");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn queue_order_raw_positions_are_never_shifted_by_missing_or_non_song_entries() {
    let track = |id: &str| json!({"type":"track","id":id,"name":id});
    let queue: Queue=serde_json::from_value(json!({"currently_playing":{"type":"episode","id":"p"},"queue":[null,track("A"),{"type":"track","id":"bad","is_playable":false},track("A"),{"type":"episode","id":"p"},track("B")]})).unwrap();
    let rows = queue_order::entries(queue, Some("spotify:playlist:X".into()));
    assert_eq!(
        rows.iter()
            .map(|e| (e.queue_slot.unwrap(), e.track.name.as_str()))
            .collect::<Vec<_>>(),
        [(2, "A"), (4, "A"), (6, "B")]
    );
    assert!(
        rows.iter().all(|e| e.context.is_none()),
        "no invented current track or per-slot context"
    );
    let empty: Queue = serde_json::from_str(r#"{"currently_playing":null,"queue":null}"#).unwrap();
    assert_eq!(empty.positioned_tracks().count(), 0);
}

#[test]
fn queue_order_measure_twenty_four_slots_and_switch_modes_without_network() {
    let dto = |id: usize| json!({"id":format!("t{id}"),"name":format!("Song {id}"),"type":"track","uri":format!("spotify:track:t{id}")});
    let json = json!({"currently_playing":dto(0),"queue":(0..24).map(|i| dto((i+1)%4)).collect::<Vec<_>>()});
    let snapshot: Queue = serde_json::from_value(json.clone()).unwrap();
    let before = snapshot.tracks();
    assert_eq!(before.len(), 4);
    let mock = Mock::signed_in();
    let mut p = scene("liked");
    p.client = Some(mock.client.clone());
    p.ytdlp = Some(false);
    p.open_view(View::Queue);
    mock.hold_get("/v1/me/player/queue")
        .reply(200, &json.to_string());
    let h = Frame::new();
    let mut settings = AppSettings::default();
    settings
        .spotify_tab_links
        .insert("t1".into(), PathBuf::from("owned.gp5"));
    let ordered = settle(&h, &mut p, &mut settings);
    assert!(ordered.label("Current · Song 0").is_some() && ordered.label("#1 · Song 1").is_some());
    assert!(
        ordered
            .label("Upcoming songs: 24 · repeats included")
            .is_some()
    );
    let rows = &p.tracks.as_ref().unwrap().1;
    assert_eq!(rows.len(), 25);
    for (i, e) in rows.iter().enumerate() {
        assert_eq!(e.queue_slot, Some(i));
        assert_eq!(e.track.id.as_deref(), Some(format!("t{}", i % 4).as_str()));
    }
    assert!(
        matches!(h.click(&mut p,&mut settings,ordered.label("Open tab").unwrap()).action,Some(SpotifyAction::OpenTab(path)) if path==PathBuf::from("owned.gp5"))
    );
    let unique = h.click(
        &mut p,
        &mut settings,
        ordered.label("Unique songs").unwrap(),
    );
    assert!(
        p.unique_queue
            && unique
                .label("One row per song, in order of first appearance.")
                .is_some()
    );
    for i in 0..4 {
        assert_eq!(
            unique
                .labels
                .iter()
                .filter(|(s, _)| s == &format!("Song {i}"))
                .count(),
            1
        );
    }
    let again = h.click(&mut p, &mut settings, unique.label("Queue order").unwrap());
    assert!(again.label("#1 · Song 1").is_some());
    mock.idle();
    assert!(!p.polling && p.next_poll.is_none());
    println!(
        "One queue GET, 24 upcoming slots from 4 repeating tracks: old projection retained 3 future occurrences after Current; Queue order retained all 24/24 in their exact slots. Two mode changes and a local-tab open made 0 further HTTP requests."
    );
}

#[test]
fn queue_order_late_refresh_cannot_overwrite_a_newer_order() {
    let mut p = scene("order");
    p.reload_view(View::Queue);
    let old = p.tracks_request;
    p.reload_view(View::Queue);
    let new = p.tracks_request;
    assert_ne!(old, new);
    let q = |id: &str| {
        queue_order::entries(
            Queue {
                currently_playing: None,
                queue: vec![Some(track(id))],
            },
            None,
        )
    };
    p.tx.send(Job::Tracks(new, View::Queue, Ok(q("new"))))
        .unwrap();
    p.tx.send(Job::Tracks(old, View::Queue, Ok(q("stale"))))
        .unwrap();
    p.process_jobs();
    let h = Frame::new();
    let f = h.draw(&mut p, &mut AppSettings::default(), vec![]);
    assert!(f.label("#1 · new").is_some() && f.label("#1 · stale").is_none());
    assert!(!p.loading_tracks);
}
