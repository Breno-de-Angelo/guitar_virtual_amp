//! Real HTTP framing on 127.0.0.1 only: synthetic sessions, no proxy,
//! redirects, browser, real session file, or process-wide environment changes.

use super::*;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread::{self, JoinHandle};

const WAIT: Duration = Duration::from_secs(5);
const OLD: &str = "fixture-old";
const FRESH: &str = "fixture-fresh";

fn session() -> Session {
    Session {
        access_token: OLD.into(),
        refresh_token: "fixture-refresh".into(),
        expires_at: u64::MAX,
        scope: Some("user-read-playback-state user-library-read user-read-currently-playing".into()),
    }
}

pub(crate) struct Mock {
    pub(crate) client: SpotifyClient,
    listener: TcpListener,
}

/// A private scratch directory, never the application's data directory.
struct SessionFile(PathBuf);

impl SessionFile {
    fn attach(client: &mut SpotifyClient) -> Self {
        let dir =
            std::env::temp_dir().join(format!("gva-spotify-test-{}", random_token(16).unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let file = Self(dir.join("session.json"));
        save_session(&file.0, &client.session(0).unwrap()).unwrap();
        Arc::get_mut(&mut client.inner).unwrap().session_path = Some(file.0.clone());
        file
    }
}

impl Drop for SessionFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_dir(self.0.parent().unwrap());
    }
}

pub(crate) struct Incoming {
    stream: TcpStream,
    body: String,
}

impl Incoming {
    pub(crate) fn rate_limit(mut self, seconds: u64) {
        write!(self.stream, "HTTP/1.1 429 Mock\r\nRetry-After: {seconds}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    }

    pub(crate) fn reply(mut self, status: u16, body: &str) {
        write!(self.stream, "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    fn json(self, value: Value) {
        self.reply(200, &value.to_string());
    }
}

impl Mock {
    pub(crate) fn signed_in() -> Self {
        Self::new(session())
    }

    pub(crate) fn hold_queue_add(&self, id: &str) -> Incoming {
        let request = self.expect(
            "POST",
            &format!("/v1/me/player/queue?uri=spotify%3Atrack%3A{id}"),
            Some(OLD),
        );
        assert!(request.body.is_empty());
        request
    }

    pub(crate) fn hold_get(&self, path: &str) -> Incoming {
        self.expect("GET", path, Some(OLD))
    }

    fn new(session: Session) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = SpotifyClient::with_session("fixture".into(), 0, Some(session), None);
        let inner = Arc::get_mut(&mut client.inner).unwrap();
        inner.loopback_port = Some(listener.local_addr().unwrap().port());
        inner.agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(WAIT))
                .build(),
        );
        Self { client, listener }
    }

    fn job<T: Send + 'static>(
        &self,
        f: impl FnOnce(&SpotifyClient) -> T + Send + 'static,
    ) -> JoinHandle<T> {
        let client = self.client.clone();
        thread::spawn(move || f(&client))
    }

    /// The test controls when each response is released, including when
    /// two clones have requests in flight. Fail rather than hang on a
    /// missing request, and reject unexpected method/path/token changes.
    fn expect(&self, method: &str, path: &str, token: Option<&str>) -> Incoming {
        let until = Instant::now() + WAIT;
        let stream = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("waiting for {method} {path}: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), format!("{method} {path} HTTP/1.1"));
        let mut length = 0;
        let mut auth = None;
        loop {
            line.clear();
            assert_ne!(
                reader.read_line(&mut line).unwrap(),
                0,
                "incomplete headers"
            );
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
            if key.eq_ignore_ascii_case("authorization") {
                auth = Some(value.trim().to_owned());
            }
        }
        assert_eq!(auth, token.map(|t| format!("Bearer {t}")));
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        Incoming {
            stream: reader.into_inner(),
            body: String::from_utf8(body).unwrap(),
        }
    }

    fn refresh(&self) -> Incoming {
        let req = self.expect("POST", "/api/token", None);
        assert_eq!(
            req.body,
            "grant_type=refresh_token&refresh_token=fixture-refresh&client_id=fixture"
        );
        req
    }

    pub(crate) fn idle(&self) {
        assert_eq!(
            self.listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn enqueue_is_one_encoded_post_and_never_replays_an_ambiguous_failure() {
    let m = Mock::new(session());
    for invalid in ["", "bad/id", "a&device_id=other", "spotify:track:A1"] {
        assert!(matches!(
            m.client.enqueue_track(invalid),
            Err(SpotifyError::Other(_))
        ));
    }
    m.idle();
    for status in [204, 503] {
        let job = m.job(|c| c.enqueue_track("A1"));
        m.hold_queue_add("A1").reply(status, "");
        if status == 204 {
            assert_eq!(job.join().unwrap(), Ok(()));
        } else {
            assert!(matches!(
                job.join().unwrap(),
                Err(SpotifyError::Api { status: 503, .. })
            ));
        }
        m.idle();
    }
    // A connection lost after the POST is equally ambiguous: do not retry.
    let job = m.job(|c| c.enqueue_track("A1"));
    drop(m.hold_queue_add("A1"));
    assert!(matches!(job.join().unwrap(), Err(SpotifyError::Http(_))));
    m.idle();
}

#[test]
fn enqueue_401_replays_only_after_rejection_and_429_stops_all_clones() {
    let m = Mock::new(session());
    let job = m.job(|c| c.enqueue_track("A1"));
    m.hold_queue_add("A1").reply(401, "{}");
    m.refresh().json(json!({"access_token":FRESH}));
    m.expect(
        "POST",
        "/v1/me/player/queue?uri=spotify%3Atrack%3AA1",
        Some(FRESH),
    )
    .rate_limit(10);
    assert_eq!(
        job.join().unwrap(),
        Err(SpotifyError::RateLimited {
            retry_after_secs: 10
        })
    );
    assert!(matches!(
        m.client.clone().enqueue_track("B2"),
        Err(SpotifyError::RateLimited { .. })
    ));
    m.idle();
}

#[test]
fn liked_songs_is_one_explicit_page_and_offsets_count_every_slot() {
    let m = Mock::new(session());
    let job = m.job(|c| c.liked_songs(50));
    m.expect("GET", "/v1/me/tracks?limit=50&offset=50", Some(OLD)).json(json!({
        "items": [null, {}, {"track":null}, {"track":{"type":"episode","id":"ep"}},
            {"track":{"type":"track","id":null}}, {"track":{"type":"track","id":"l","is_local":true}},
            {"track":{"type":"track","id":"x","is_playable":false}},
            {"track":{"type":"track","id":"t","album":null,"artists":[null,{"name":"A"}],
                "external_urls":null,"duration_ms":null,"name":null}}],
        "next":"/never-follow-this", "total":110
    }));
    let page = job.join().unwrap().unwrap();
    assert_eq!(page.next_offset, Some(58));
    assert_eq!(page.tracks.len(), 1);
    assert_eq!(page.tracks[0].id.as_deref(), Some("t"));
    assert_eq!(page.tracks[0].artists_label(), "A");
    m.idle();

    let job = m.job(|c| c.liked_songs(58));
    m.expect("GET", "/v1/me/tracks?limit=50&offset=58", Some(OLD))
        .json(json!({
            "items":[{"is_local":true, "track":{"id":"l","type":"track"}}], "next":"/another-page"
        }));
    let page = job.join().unwrap().unwrap();
    assert!(page.tracks.is_empty());
    assert_eq!(page.next_offset, Some(59));
    let job = m.job(|c| c.liked_songs(59));
    m.expect("GET", "/v1/me/tracks?limit=50&offset=59", Some(OLD))
        .json(json!({"items":null,"next":"/no-progress"}));
    assert_eq!(job.join().unwrap(), Ok(LikedPage::default()));
}

#[test]
fn null_or_missing_page_data_is_empty_and_a_final_page_has_no_next_offset() {
    let m = Mock::new(session());
    for response in [
        Value::Null,
        json!({}),
        json!({"artists":null}),
        json!({"artists":{"items":null}}),
    ] {
        let job = m.job(|c| c.search("empty", SearchKind::Artists));
        m.expect("GET", "/v1/search?q=empty&type=artist&limit=10", Some(OLD))
            .json(response);
        assert_eq!(job.join().unwrap(), Ok(SearchResults::default()));
    }
    let job = m.job(|c| c.liked_songs(0));
    m.expect("GET", "/v1/me/tracks?limit=50&offset=0", Some(OLD))
        .json(json!({
            "items":[{"track":{"id":"last","type":"track"}}], "next":null
        }));
    let last = job.join().unwrap().unwrap();
    assert_eq!(last.tracks[0].id.as_deref(), Some("last"));
    assert_eq!(last.next_offset, None);
    m.idle();
}

#[test]
fn search_encodes_the_query_selects_one_type_and_caps_each_result() {
    let m = Mock::new(session());
    let mut tracks = vec![
        Value::Null,
        json!({"id":"ep","type":"episode"}),
        json!({"id":"x","type":"track","is_local":true}),
    ];
    tracks.extend((0..12).map(|i| json!({"id":format!("t{i}"),"type":"track"})));
    let mut artists = vec![
        Value::Null,
        json!({"id":null}),
        json!({"id":"a","name":"Band",
        "images":[null,{"url":"fixture-art"}], "external_urls":{"spotify":"fixture-link"}}),
    ];
    artists
        .extend((0..12).map(|i| json!({"id":format!("a{i}"), "images":null,"external_urls":null})));
    let both = json!({"artists":{"items":artists}, "tracks":{"items":tracks}});

    let job = m.job(|c| c.search("Café & A+B?type=artist", SearchKind::Tracks));
    m.expect(
        "GET",
        "/v1/search?q=Caf%C3%A9%20%26%20A%2BB%3Ftype%3Dartist&type=track&limit=10",
        Some(OLD),
    )
    .json(both.clone());
    let found = job.join().unwrap().unwrap();
    assert!(found.artists.is_empty());
    assert_eq!(found.tracks.len(), 10);
    assert_eq!(found.tracks[0].id.as_deref(), Some("t0"));
    assert_eq!(found.tracks[9].id.as_deref(), Some("t9"));

    let job = m.job(|c| c.search("band", SearchKind::Artists));
    m.expect("GET", "/v1/search?q=band&type=artist&limit=10", Some(OLD))
        .json(both);
    let found = job.join().unwrap().unwrap();
    assert!(found.tracks.is_empty());
    assert_eq!(found.artists.len(), 10);
    let a = &found.artists[0];
    assert_eq!((&*a.id, &*a.name), ("a", "Band"));
    assert_eq!(a.images[0].url, "fixture-art");
    assert_eq!(a.external_urls.spotify.as_deref(), Some("fixture-link"));
    assert_eq!(found.artists[9].id, "a8");
    assert_eq!(
        m.client.search(" \t", SearchKind::Artists),
        Ok(SearchResults::default())
    );
    m.idle();
}

#[test]
fn artist_context_and_transfer_use_distinct_put_requests() {
    let m = Mock::new(session());
    const DEVICE: &str = "desk/é +:?\" ";
    let job = m.job(SpotifyClient::devices);
    m.expect("GET", "/v1/me/player/devices", Some(OLD)).json(json!({"devices":[
        null, {"id":DEVICE,"is_active":true}, {"id":"blocked","is_restricted":true}, {"id":null}, {"id":" "}, {}
    ]}));
    let devices = job.join().unwrap().unwrap();
    assert_eq!(
        devices.iter().map(Device::transferable).collect::<Vec<_>>(),
        [true, false, false, false, false]
    );
    let job = m.job(move |c| c.transfer_playback(devices[0].id.as_deref().unwrap()));
    let req = m.expect("PUT", "/v1/me/player", Some(OLD));
    assert_eq!(
        serde_json::from_str::<Value>(&req.body).unwrap(),
        json!({"device_ids":[DEVICE]})
    );
    req.reply(204, "");
    assert_eq!(job.join().unwrap(), Ok(()));

    let job = m.job(|c| c.play_artist("Artist123"));
    let req = m.expect("PUT", "/v1/me/player/play", Some(OLD));
    assert_eq!(
        serde_json::from_str::<Value>(&req.body).unwrap(),
        json!({"context_uri":"spotify:artist:Artist123"})
    );
    req.reply(204, "");
    assert_eq!(job.join().unwrap(), Ok(()));
    assert!(matches!(
        m.client.play_artist("../me"),
        Err(SpotifyError::Other(_))
    ));
    assert!(matches!(
        m.client.transfer_playback(" "),
        Err(SpotifyError::Other(_))
    ));
    m.idle();
}

#[test]
fn rate_limit_returns_on_headers_and_blocks_other_endpoints_and_clones() {
    let m = Mock::new(session());
    let job = m.job(SpotifyClient::playback);
    let mut req = m.expect("GET", "/v1/me/player", Some(OLD));
    // No body ever arrives. Waiting for it or sleeping/retrying would fail.
    write!(
        req.stream,
        "HTTP/1.1 429 Mock\r\nRetry-After: 8\r\nContent-Length: 99\r\n\r\n"
    )
    .unwrap();
    assert_eq!(
        job.join().unwrap(),
        Err(SpotifyError::RateLimited {
            retry_after_secs: 8
        })
    );
    assert!(matches!(
        m.client.clone().pause(),
        Err(SpotifyError::RateLimited {
            retry_after_secs: 1..=8
        })
    ));
    assert!(matches!(
        m.client.devices(),
        Err(SpotifyError::RateLimited {
            retry_after_secs: 1..=8
        })
    ));
    m.idle();
}

#[test]
fn a_401_refreshes_once_even_across_a_server_retry() {
    let m = Mock::new(session());
    let job = m.job(SpotifyClient::playback);
    m.expect("GET", "/v1/me/player", Some(OLD)).reply(401, "{}");
    m.refresh().json(json!({"access_token":FRESH}));
    m.expect("GET", "/v1/me/player", Some(FRESH))
        .reply(503, "{}");
    m.expect("GET", "/v1/me/player", Some(FRESH)).reply(204, "");
    assert_eq!(job.join().unwrap(), Ok(None));
    assert!(m.client.has_scope("user-library-read"));
    m.idle();
}

#[test]
fn parallel_401s_share_a_refresh_and_repeated_rejection_clears_the_session() {
    let mut m = Mock::new(session());
    let file = SessionFile::attach(&mut m.client);
    let one = m.job(SpotifyClient::playback);
    let two = m.job(SpotifyClient::playback);
    let old = m.expect("GET", "/v1/me/player", Some(OLD));
    let other_old = m.expect("GET", "/v1/me/player", Some(OLD));
    old.reply(401, "{}");
    m.refresh().json(json!({"access_token":FRESH}));
    let fresh = m.expect("GET", "/v1/me/player", Some(FRESH));
    other_old.reply(401, "{}");
    let other_fresh = m.expect("GET", "/v1/me/player", Some(FRESH));
    // Both workers may get a final 401; only the first invalidates this login.
    fresh.reply(401, "{}");
    other_fresh.reply(401, "{}");
    let errors = [
        one.join().unwrap().unwrap_err(),
        two.join().unwrap().unwrap_err(),
    ];
    assert!(errors.contains(&SpotifyError::NotSignedIn));
    assert!(errors.contains(&SpotifyError::Cancelled));
    assert!(!m.client.is_signed_in());
    assert!(!m.client.has_scope("user-library-read"));
    assert!(!file.0.try_exists().unwrap());
    assert_eq!(m.client.playback(), Err(SpotifyError::NotSignedIn));
    m.idle();
}

#[test]
fn ui_checks_and_disconnect_do_not_wait_for_refresh_or_resurrect_the_session() {
    let mut m = Mock::new(Session {
        expires_at: 0,
        ..session()
    });
    let file = SessionFile::attach(&mut m.client);
    let job = m.job(SpotifyClient::playback);
    let refresh = m.refresh(); // Still waiting for HTTP on the worker.
    assert!(m.client.inner.auth.try_lock().is_ok());
    assert!(m.client.is_signed_in());
    assert!(m.client.has_scope("user-library-read"));
    for absent in [
        "",
        "read",
        "user-library",
        "user-library-read-extra",
        "user-library-read user-read-playback-state",
    ] {
        assert!(!m.client.has_scope(absent));
    }
    m.client.sign_out();
    refresh.json(json!({"access_token":FRESH}));
    assert_eq!(job.join().unwrap(), Err(SpotifyError::Cancelled));
    assert!(!m.client.is_signed_in());
    assert!(!file.0.try_exists().unwrap());
    assert_eq!(m.client.playback(), Err(SpotifyError::NotSignedIn));
    m.idle();
}

#[test]
fn late_refresh_cannot_unlink_a_new_login_and_late_login_cannot_undo_disconnect() {
    let mut m = Mock::new(Session {
        expires_at: 0,
        ..session()
    });
    let file = SessionFile::attach(&mut m.client);
    let old_job = m.job(SpotifyClient::playback);
    let old_refresh = m.refresh();
    let exchange = || {
        let epoch = m.client.inner.auth.lock().unwrap().epoch;
        m.job(move |c| {
            c.exchange_code(
                "fixture-code",
                "fixture-verifier",
                "fixture-redirect",
                epoch,
                &AtomicBool::new(false),
            )
        })
    };
    let new_login = exchange();
    m.expect("POST", "/api/token", None)
        .json(json!({"access_token":FRESH,"scope":"new-grant"}));
    assert_eq!(new_login.join().unwrap(), Ok(()));
    old_refresh.reply(400, r#"{"error":"invalid_grant"}"#);
    assert_eq!(old_job.join().unwrap(), Err(SpotifyError::Cancelled));
    assert!(m.client.has_scope("new-grant"));
    assert_eq!(load_session(&file.0).unwrap().access_token, FRESH);

    let cancelled_login = exchange();
    let late_response = m.expect("POST", "/api/token", None);
    m.client.sign_out();
    late_response.json(json!({"access_token":"fixture-late"}));
    assert_eq!(
        cancelled_login.join().unwrap(),
        Err(SpotifyError::Cancelled)
    );
    assert!(!m.client.is_signed_in());
    assert!(!file.0.try_exists().unwrap());
    m.idle();
}

#[test]
fn a_storage_failure_warns_without_leaking_tokens_or_blocking_sign_out() {
    let mut m = Mock::new(Session {
        expires_at: 0,
        ..session()
    });
    let file = SessionFile::attach(&mut m.client);
    // A directory is not a writable/removable session file, on all platforms.
    Arc::get_mut(&mut m.client.inner).unwrap().session_path = file.0.parent().map(Into::into);
    let job = m.job(SpotifyClient::playback);
    m.refresh().json(json!({"access_token":FRESH}));
    m.expect("GET", "/v1/me/player", Some(FRESH)).reply(204, "");
    assert_eq!(job.join().unwrap(), Ok(None));
    let warning = m.client.take_storage_notice().unwrap();
    assert!(warning.contains("could not be saved") && !warning.contains(FRESH));
    m.client.sign_out();
    assert!(!m.client.is_signed_in());
    assert!(
        m.client
            .take_storage_notice()
            .unwrap()
            .contains("spotify.com/account/apps")
    );
    assert!(m.client.take_storage_notice().is_none());
}

#[test]
fn revoked_grant_signs_out_but_missing_scope_and_refresh_throttling_do_not() {
    let m = Mock::new(Session {
        expires_at: 0,
        ..session()
    });
    let job = m.job(SpotifyClient::playback);
    m.refresh().reply(400, r#"{"error":"invalid_grant"}"#);
    assert_eq!(job.join().unwrap(), Err(SpotifyError::NotSignedIn));
    assert!(!m.client.is_signed_in());
    m.idle();

    let m = Mock::new(Session {
        expires_at: 0,
        ..session()
    });
    let job = m.job(SpotifyClient::playback);
    m.refresh().reply(429, "{}");
    assert_eq!(
        job.join().unwrap(),
        Err(SpotifyError::RateLimited {
            retry_after_secs: DEFAULT_COOLDOWN_SECS
        })
    );
    assert!(matches!(
        m.client.clone().liked_songs(0),
        Err(SpotifyError::RateLimited { .. })
    ));
    assert!(m.client.is_signed_in());
    m.idle();

    let m = Mock::new(Session {
        scope: None,
        ..session()
    });
    assert!(!m.client.has_scope("user-library-read"));
    let job = m.job(|c| c.liked_songs(0));
    m.expect("GET", "/v1/me/tracks?limit=50&offset=0", Some(OLD))
        .reply(401, r#"{"error":{"message":"Permissions missing"}}"#);
    assert!(job.join().unwrap().unwrap_err().is_missing_scope());
    assert!(m.client.is_signed_in());
    m.idle();
}
