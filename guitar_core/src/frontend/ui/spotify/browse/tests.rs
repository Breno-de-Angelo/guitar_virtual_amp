use super::*;

mod enqueue;
mod order;
mod ready_filter;

fn scene(name: &str) -> SpotifyPanel {
    let mut panel = SpotifyPanel::with_client(None);
    panel.seed_snapshot(name, None);
    panel
}

fn track(id: &str) -> Track {
    Track {
        id: Some(id.into()),
        name: id.into(),
        kind: "track".into(),
        ..Default::default()
    }
}

#[test]
fn liked_load_more_retries_the_same_offset_and_discards_old_view_replies() {
    let mut p = scene("liked");
    p.open_view(View::Liked);
    let first = p.browse.request;
    p.load_liked(0);
    assert_eq!(
        p.browse.request, first,
        "an in-flight page isn't requested twice"
    );
    p.finish_liked(
        first,
        0,
        Ok(LikedPage {
            tracks: vec![track("first")],
            next_offset: Some(50),
        }),
    );
    p.load_liked(50);
    p.finish_liked(
        p.browse.request,
        50,
        Err(SpotifyError::Http("offline".into())),
    );
    assert_eq!(p.browse.next_offset, Some(50));
    assert_eq!(p.browse.liked.as_ref().unwrap().len(), 1);
    assert!(p.message.as_ref().unwrap().0.contains("offline"));
    p.load_liked(50);
    let old = p.browse.request;
    p.finish_liked(
        old,
        50,
        Ok(LikedPage {
            tracks: vec![track("next")],
            next_offset: None,
        }),
    );
    assert_eq!(p.browse.liked, Some(vec![track("first"), track("next")]));
    p.open_view(View::Search);
    p.open_view(View::Liked);
    p.finish_liked(old, 50, Ok(LikedPage::default()));
    assert!(p.browse.liked.is_none());
    assert!(p.browse.busy, "still waiting for the new first page");
}

#[test]
fn a_slow_catalog_reply_does_not_replace_a_new_search() {
    let mut p = scene("search");
    p.open_view(View::Search);
    assert!(!p.browse.busy, "selecting Search doesn't submit a query");
    p.browse.query = " ".into();
    p.submit_search();
    assert!(!p.browse.busy);
    p.browse.query = "  first  ".into();
    p.submit_search();
    let first = p.browse.request;
    assert_eq!(p.browse.submitted.as_deref(), Some("first"));
    p.browse.query = "second".into();
    p.submit_search();
    let second = p.browse.request;
    assert_ne!(second, first);
    let wanted = SearchResults {
        artists: vec![SearchArtist {
            id: "a".into(),
            name: "A".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    p.finish_search(second, Ok(wanted.clone()));
    p.finish_search(first, Ok(SearchResults::default()));
    assert_eq!(p.browse.results, Some(wanted));
    assert!(!p.browse.busy);
}

#[test]
fn upgrading_library_scope_does_not_disable_queue_recent_or_search() {
    let mut p = scene("liked");
    let old = spotify::SCOPES
        .iter()
        .copied()
        .filter(|s| *s != "user-library-read")
        .collect::<Vec<_>>()
        .join(" ");
    let session = crate::tone3000::client::Session {
        access_token: "fixture".into(),
        refresh_token: "fixture".into(),
        expires_at: u64::MAX,
        scope: Some(old),
    };
    p.client = Some(SpotifyClient::with_session(
        "fixture".into(),
        0,
        Some(session),
        None,
    ));
    for view in [View::Queue, View::Recent, View::Search] {
        assert!(!p.missing_scope(&view));
    }
    p.open_view(View::Liked);
    assert!(p.missing_scope(&View::Liked));
    assert!(!p.browse.busy);
    let frame = Frame::new().draw(&mut p, &mut AppSettings::default(), vec![]);
    assert!(frame.label("Connect to Spotify again").is_some());
    assert!(
        frame
            .labels
            .iter()
            .any(|(s, _)| s.contains("read your Liked Songs"))
    );
    assert!(frame.label("Load songs").is_none());
    // A scope rejection returned by the API leads to the same one-click re-consent UI.
    p.client = None;
    p.view_error(
        &View::Liked,
        SpotifyError::Api {
            status: 403,
            reason: None,
            message: "Insufficient client scope".into(),
        },
    );
    assert!(p.missing_scope(&View::Liked));
    assert!(!p.missing_scope(&View::Recent));
}

#[test]
fn changing_song_offers_a_different_tab_but_only_a_click_opens_it() {
    let mut p = scene("liked");
    let mut settings = AppSettings::default();
    let path = PathBuf::from("tabs/my-own-arrangement.gp5");
    settings
        .spotify_tab_links
        .insert("other".into(), path.clone());
    let h = Frame::new();
    let first = h.draw(&mut p, &mut settings, vec![]);
    assert!(first.action.is_none());
    assert!(first.label("Harbor Lights - Copper Skies.gp5").is_some());
    p.dismissed_tab = true;
    p.tx.send(Job::Playback(Ok(p.playback.clone().map(Box::new))))
        .unwrap();
    let repeat = h.draw(&mut p, &mut settings, vec![]);
    assert!(repeat.action.is_none() && repeat.label("Show local tab").is_some());
    assert!(
        repeat.label("Open local tab").is_none(),
        "a poll must not re-offer a dismissed song"
    );
    p.tx.send(Job::Playback(Ok(Some(Box::new(PlaybackState {
        item: Some(track("other")),
        ..Default::default()
    })))))
    .unwrap();
    let second = h.draw(&mut p, &mut settings, vec![]);
    assert!(second.action.is_none());
    assert!(second.label("my-own-arrangement.gp5").is_some());
    assert!(second.label("Harbor Lights - Copper Skies.gp5").is_none());
    let clicked = h.click(
        &mut p,
        &mut settings,
        second.label("Open local tab").unwrap(),
    );
    assert!(matches!(clicked.action, Some(SpotifyAction::OpenTab(ref p)) if p == &path));
    p.tx.send(Job::Playback(Ok(None))).unwrap();
    let stopped = h.draw(&mut p, &mut settings, vec![]);
    assert!(stopped.action.is_none());
    assert!(stopped.label("Open local tab").is_none());
}

#[test]
fn no_match_opens_a_local_lookup_and_remembers_the_chosen_file_for_that_song() {
    let mut p = scene("liked");
    let mut settings = AppSettings::default();
    let h = Frame::new();
    let list = h.draw(&mut p, &mut settings, vec![]);
    let modal = h.click(&mut p, &mut settings, list.label("Find local tab").unwrap());
    assert!(modal.action.is_none());
    assert!(p.tab_lookup.is_some());
    // A window needs a sizing frame. Playback can move while the player is choosing.
    p.tx.send(Job::Playback(Ok(None))).unwrap();
    h.draw(&mut p, &mut settings, vec![]);
    let modal = h.draw(&mut p, &mut settings, vec![]);
    assert!(modal.label("Link a local tab").is_some());
    let chosen = h.click(
        &mut p,
        &mut settings,
        modal.label("Harbor Lights - Copper Skies.gp5").unwrap(),
    );
    assert!(chosen.action.is_none(), "linking doesn't navigate");
    assert!(p.tab_lookup.is_none());
    let saved: AppSettings =
        serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(
        saved.spotify_tab_links,
        std::collections::BTreeMap::from([(
            "demo2".into(),
            PathBuf::from("Demo/Harbor Lights - Copper Skies.gp5")
        )])
    );
}

#[test]
fn picker_only_transfers_to_an_available_nonactive_device() {
    let mut p = scene("devices");
    p.browse.devices.as_mut().unwrap().push(Device {
        name: "Locked".into(),
        id: Some("d".into()),
        is_restricted: true,
        ..Device::default()
    });
    let mut settings = AppSettings::default();
    let h = Frame::new();
    for label in ["Laptop · Active", "Locked · Unavailable"] {
        let frame = h.draw(&mut p, &mut settings, vec![]);
        h.click(&mut p, &mut settings, frame.label(label).unwrap());
        assert!(!p.browse.transferring, "{label}");
    }
    let frame = h.draw(&mut p, &mut settings, vec![]);
    h.click(
        &mut p,
        &mut settings,
        frame.label("Studio Monitor · Transfer here").unwrap(),
    );
    assert!(p.browse.transferring);
    p.tx.send(Job::Transferred("Studio Monitor".into(), Ok(())))
        .unwrap();
    let frame = h.draw(&mut p, &mut settings, vec![]);
    assert!(frame.label("Transfer requested: Studio Monitor.").is_some());
    assert!(!p.browse.devices_open && !p.browse.transferring);
    assert!(p.next_poll.is_some());
}

#[test]
fn artist_results_drill_down_to_an_explicit_track_query_with_local_lookup() {
    let mut p = scene("search");
    let mut settings = AppSettings::default();
    let h = Frame::new();
    let frame = h.draw(&mut p, &mut settings, vec![]);
    let drill = h.click(&mut p, &mut settings, frame.label("Find tracks").unwrap());
    assert!(drill.action.is_none());
    assert_eq!(p.browse.kind, SearchKind::Tracks);
    assert_eq!(
        p.browse.submitted.as_deref(),
        Some("artist:\"Harbor Lights\"")
    );
    p.finish_search(
        p.browse.request,
        Ok(SearchResults {
            tracks: vec![track("result")],
            ..Default::default()
        }),
    );
    let frame = h.draw(&mut p, &mut settings, vec![]);
    assert!(frame.label("result").is_some() && frame.label("Play").is_some());
    assert!(frame.label("Find local tab").is_some());
    assert!(
        !frame
            .labels
            .iter()
            .any(|(s, _)| s.contains("Transcribe") || s.contains("YouTube"))
    );
}

#[test]
fn a_held_http_response_leaves_frames_interactive_then_shows_the_429_wait() {
    let mock = crate::spotify::client::offline_tests::Mock::signed_in();
    let mut p = scene("search");
    p.client = Some(mock.client.clone());
    p.browse.kind = SearchKind::Tracks;
    p.browse.query = "fixture".into();
    p.submit_search();
    let held = mock.hold_get("/v1/search?q=fixture&type=track&limit=10");
    let h = Frame::new();
    let mut settings = AppSettings::default();
    // If a frame waits on the HTTP worker, the mock times out before a
    // response can be released and the assertions below fail.
    for _ in 0..5 {
        let frame = h.draw(&mut p, &mut settings, vec![]);
        assert!(frame.label("Search Spotify").is_some() && p.browse.busy);
    }
    held.rate_limit(60);
    let until = Instant::now() + Duration::from_secs(5);
    while p.browse.busy && Instant::now() < until {
        p.process_jobs();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!p.browse.busy);
    let frame = h.draw(&mut p, &mut settings, vec![]);
    assert!(
        frame
            .labels
            .iter()
            .any(|(s, _)| s.contains("Spotify rate limit: requests paused for"))
    );
    p.request_playback(Duration::ZERO);
    p.poll_playback_if_due();
    assert!(!p.polling, "no automatic poll workers during Retry-After");
}

#[test]
fn an_expired_session_drops_results_and_shows_a_real_sign_in_action() {
    let mut p = scene("liked");
    p.offline_scene = false;
    p.client = Some(SpotifyClient::with_session("fixture".into(), 0, None, None));
    p.tx.send(Job::Command(Err(SpotifyError::NotSignedIn)))
        .unwrap();
    let frame = Frame::new().draw(&mut p, &mut AppSettings::default(), vec![]);
    assert!(
        frame
            .label("Spotify session expired: connect again.")
            .is_some()
    );
    assert!(frame.label("Connect to Spotify").is_some());
    assert!(p.browse.liked.is_none() && p.playback.is_none());
}

#[test]
fn disconnect_warns_before_forgetting_manual_links_and_never_deletes_tabs() {
    let mut p = scene("liked");
    let mut settings = AppSettings::default();
    let tag = crate::tone3000::client::random_token(12).unwrap();
    let path = std::env::temp_dir().join(format!("spotify-owned-tab-{tag}.gp5"));
    std::fs::File::create_new(&path).unwrap();
    settings
        .spotify_tab_links
        .insert("demo1".into(), path.clone());
    let h = Frame::new();
    let frame = h.draw(&mut p, &mut settings, vec![]);
    let prompt = h.click(&mut p, &mut settings, frame.label("Disconnect").unwrap());
    assert!(p.started && settings.spotify_tab_links.contains_key("demo1"));
    h.click(&mut p, &mut settings, prompt.label("Cancel").unwrap());
    assert!(!p.browse.confirm_disconnect && p.started);
    let frame = h.draw(&mut p, &mut settings, vec![]);
    let prompt = h.click(&mut p, &mut settings, frame.label("Disconnect").unwrap());
    h.click(
        &mut p,
        &mut settings,
        prompt.label("Disconnect and forget links").unwrap(),
    );
    assert!(settings.spotify_tab_links.is_empty() && !p.started);
    assert!(path.is_file());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn disconnect_drops_remote_state_and_ignores_late_account_jobs() {
    let mut p = scene("devices");
    let old = p.tx.clone();
    let _ = p.tab_for(&track("cached"), &AppSettings::default());
    p.forget_account();
    assert!(old.send(Job::Devices(Ok(vec![]))).is_err());
    assert!(p.user.is_none() && p.playback.is_none() && p.browse.devices.is_none());
    assert!(p.browse.liked.is_none() && p.browse.results.is_none() && p.match_cache.is_empty());
    assert!(!p.browse.devices_open && !p.polling && !p.started);
}

// Exercise the production egui page, including real button hit-testing, with
// no browser, OS window, audio device, disk credentials or HTTP requests.
struct Frame(egui::Context);
struct Drawn {
    labels: Vec<(String, egui::Pos2)>,
    action: Option<SpotifyAction>,
}

impl Drawn {
    fn label(&self, text: &str) -> Option<egui::Pos2> {
        self.labels.iter().find(|(s, _)| s == text).map(|(_, p)| *p)
    }
}

impl Frame {
    fn new() -> Self {
        Self(egui::Context::default())
    }

    fn draw(
        &self,
        p: &mut SpotifyPanel,
        settings: &mut AppSettings,
        events: Vec<egui::Event>,
    ) -> Drawn {
        let mut action = None;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 840.0));
        let out = self.0.run(
            egui::RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(a) = p.ui(ui, settings) {
                        action = Some(a);
                    }
                });
            },
        );
        let labels = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => {
                    let pos = t.visual_bounding_rect().center();
                    s.clip_rect
                        .contains(pos)
                        .then(|| (t.galley.job.text.clone(), pos))
                }
                _ => None,
            })
            .collect();
        Drawn { labels, action }
    }

    fn click(&self, p: &mut SpotifyPanel, settings: &mut AppSettings, pos: egui::Pos2) -> Drawn {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        self.draw(
            p,
            settings,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        self.draw(p, settings, vec![button(false)])
    }
}
