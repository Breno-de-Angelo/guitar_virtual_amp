use super::*;
use crate::shared::tab::library::TabInfo;

/// Private scratch with real files for the existence check; never touches a
/// player's tab folder. Imported metadata is injected just like a completed scan.
struct Tabs(PathBuf);
impl Tabs {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "gva-ready-{}",
            crate::tone3000::client::random_token(12).unwrap()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        use crate::shared::tab::{
            export::score_to_gp5,
            import::load_score_file,
            model::{MasterBar, Score, ScoreTrack},
        };
        let path = self.0.join(name);
        let score = Score {
            title: "Original fixture".into(),
            initial_tempo: 100.0,
            bars: vec![MasterBar {
                numerator: 4,
                denominator: 4,
                ..Default::default()
            }],
            tracks: vec![ScoreTrack {
                name: "Guitar".into(),
                tuning: vec![64, 59, 55, 50, 45, 40],
                ..Default::default()
            }],
            ..Default::default()
        };
        std::fs::write(&path, score_to_gp5(&score).unwrap()).unwrap();
        assert_eq!(load_score_file(&path).unwrap().title, score.title);
        path
    }
}
impl Drop for Tabs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wait_for(
    h: &Frame,
    p: &mut SpotifyPanel,
    settings: &mut AppSettings,
    count: usize,
    total: usize,
) -> Drawn {
    let expected = format!("With a tab: {count} of {total} loaded");
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        let frame = h.draw(p, settings, vec![]);
        assert!(
            frame.action.is_none(),
            "filtering is never an OpenTab action"
        );
        if frame.label(&expected).is_some() {
            return frame;
        }
        assert!(
            Instant::now() < until,
            "missing {expected:?}; last labels: {:?}",
            frame.labels
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn select_filter(h: &Frame, p: &mut SpotifyPanel, settings: &mut AppSettings) {
    let frame = h.draw(p, settings, vec![]);
    assert!(
        h.click(p, settings, frame.label("With local tabs").unwrap())
            .action
            .is_none()
    );
}

#[test]
fn ready_filter_uses_existing_manual_and_metadata_paths_without_any_http_or_player_commands() {
    let tabs = Tabs::new();
    let disk = tabs.file("track01.gp5");
    let manual = tabs.file("my arrangement.gp");
    // A missing manual file must not silently open a different arrangement.
    let wrong_arrangement = tabs.file("Lantern Quartet - Second Window.gp5");
    let removed = tabs.file("Harbor Lights - West of the Bridge.gp5");
    let library = LibraryIndex::with_info(
        vec![disk.clone(), wrong_arrangement, removed.clone()],
        vec![Some(TabInfo {
            title: "Copper Skies".into(),
            artist: "Harbor Lights".into(),
        })],
    );
    std::fs::remove_file(removed).unwrap();
    let mut p = scene("liked");
    p.library = Arc::new(library);
    let mock = crate::spotify::client::offline_tests::Mock::signed_in();
    p.client = Some(mock.client.clone());
    let mut settings = AppSettings::default();
    settings
        .spotify_tab_links
        .insert("demo2".into(), tabs.0.join("missing.gp5"));
    settings
        .spotify_tab_links
        .insert("demo4".into(), manual.clone());
    let h = Frame::new();
    select_filter(&h, &mut p, &mut settings);
    let filtered = wait_for(&h, &mut p, &mut settings, 2, 4);
    assert!(
        filtered.label("Second Window").is_none() && filtered.label("West of the Bridge").is_none()
    );
    assert!(
        filtered.label("Paper Satellites").is_some() && filtered.label("Find local tab").is_none()
    );
    let opens: Vec<_> = filtered
        .labels
        .iter()
        .filter(|(s, _)| s == "Open tab")
        .map(|(_, pos)| *pos)
        .collect();
    assert_eq!(opens.len(), 2);
    assert!(
        matches!(h.click(&mut p, &mut settings, opens[0]).action, Some(SpotifyAction::OpenTab(path)) if path == disk)
    );
    assert!(
        matches!(h.click(&mut p, &mut settings, opens[1]).action, Some(SpotifyAction::OpenTab(path)) if path == manual)
    );
    assert_eq!(
        p.browse.next_offset,
        Some(50),
        "toggling did not load the next page"
    );
    assert!(!p.browse.busy && !p.polling);
    mock.idle();
}

#[test]
fn ready_filter_keeps_loaded_order_across_pages_and_updates_on_relink_and_rescan() {
    let tabs = Tabs::new();
    let present = tabs.file("otherwise unmatchable.gp");
    let mut p = scene("liked");
    p.library = Arc::new(LibraryIndex::default());
    p.finish_liked(
        p.browse.request,
        0,
        Ok(LikedPage {
            tracks: vec![track("a"), track("b")],
            next_offset: Some(2),
        }),
    );
    let mut settings = AppSettings::default();
    settings
        .spotify_tab_links
        .insert("b".into(), present.clone());
    let h = Frame::new();
    select_filter(&h, &mut p, &mut settings);
    let first = wait_for(&h, &mut p, &mut settings, 1, 2);
    assert!(first.label("b").is_some() && first.label("a").is_none());
    let _ = h.click(&mut p, &mut settings, first.label("Load more").unwrap());
    assert!(p.browse.busy);
    p.finish_liked(
        p.browse.request,
        2,
        Ok(LikedPage {
            tracks: vec![track("c"), track("d")],
            next_offset: None,
        }),
    );
    let next = wait_for(&h, &mut p, &mut settings, 1, 4);
    assert!(next.label("b").is_some() && next.label("Load more").is_none());
    // Same map length, different owner; settings can be changed on the Tabs page too.
    settings.spotify_tab_links.remove("b");
    settings
        .spotify_tab_links
        .insert("d".into(), present.clone());
    let relink = wait_for(&h, &mut p, &mut settings, 1, 4);
    assert!(relink.label("d").is_some() && relink.label("b").is_none());
    let auto = tabs.file("a.gp5");
    p.tx.send(Job::Library(
        p.library_dirs.clone(),
        LibraryIndex::new(vec![auto]),
    ))
    .unwrap();
    let populated = wait_for(&h, &mut p, &mut settings, 2, 4);
    assert!(populated.label("a").unwrap().y < populated.label("d").unwrap().y);
    // Replacing a page with another of the same size cannot retain old indices.
    p.finish_liked(
        p.browse.request,
        0,
        Ok(LikedPage {
            tracks: vec![track("w"), track("x"), track("y"), track("z")],
            next_offset: Some(4),
        }),
    );
    let empty = wait_for(&h, &mut p, &mut settings, 0, 4);
    assert!(empty.label("Load more").is_some() && empty.label("Open tab").is_none());
    let all = h.click(&mut p, &mut settings, empty.label("All songs").unwrap());
    assert!(all.label("x").is_some() && all.label("Find local tab").is_some());
}

#[test]
fn ready_filter_reduces_candidate_rows_in_a_250_song_session() {
    // Deterministic discovery benchmark: last of five 50-slot pages loaded;
    // find every openable tab, preserving the order shown by Spotify.
    let tabs = Tabs::new();
    let mut p = scene("liked");
    let mut settings = AppSettings::default();
    let mut files = Vec::new();
    let tracks: Vec<_> = (0..250)
        .map(|i| {
            let id = format!("Study {i:03}");
            if i % 25 == 24 {
                files.push(tabs.file(&format!("{id}.gp5")));
            } else if i % 50 == 0 {
                settings
                    .spotify_tab_links
                    .insert(id.clone(), tabs.file(&format!("Manual {i}.gp")));
            }
            track(&id)
        })
        .collect();
    p.library = Arc::new(LibraryIndex::new(files));
    let before: Vec<_> = tracks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| p.tab_for(t, &settings).map(|(path, _)| (i, path)))
        .collect();
    assert_eq!(before.len(), 15);
    assert_eq!(before.last().unwrap().0, 249);
    p.finish_liked(
        p.browse.request,
        0,
        Ok(LikedPage {
            tracks,
            next_offset: None,
        }),
    );
    let h = Frame::new();
    select_filter(&h, &mut p, &mut settings);
    wait_for(&h, &mut p, &mut settings, 15, 250);
    let after: Vec<_> = p
        .browse
        .ready_tabs
        .rows()
        .iter()
        .map(|r| (r.index, r.path.clone()))
        .collect();
    assert_eq!(after, before, "exactly the same playable tabs, in order");
    println!(
        "250 loaded songs; 10 filename matches + 5 manual links. To inspect all 15 tabs: 250 rows before, {} now (94% fewer), same ordered files.",
        after.len()
    );
}
