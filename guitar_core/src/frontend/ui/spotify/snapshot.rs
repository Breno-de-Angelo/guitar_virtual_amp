//! A signed-in-looking scene for `tools/ui_snapshots`. Every title and device
//! is fictional. There is no Spotify client, credential, remote image or poll.

use super::*;
use crate::spotify::{
    SearchArtist,
    types::{Album, Artist},
};

impl SpotifyPanel {
    pub(crate) fn seed_snapshot(&mut self, scene: &str, tab_folder: Option<&std::path::Path>) {
        self.forget_account();
        self.client = None;
        self.offline_scene = true;
        self.started = true;
        self.message = None;
        self.user = Some(User {
            id: "fixture".into(),
            display_name: Some("Demo".into()),
        });
        self.playlists = Some(Vec::new());
        let track = |id: &str, name: &str, artist: &str, duration_ms| Track {
            id: Some(id.into()),
            name: name.into(),
            kind: "track".into(),
            uri: format!("spotify:track:{id}"),
            artists: vec![Artist {
                name: artist.into(),
            }],
            album: Album {
                name: "Coastlines".into(),
                ..Default::default()
            },
            duration_ms,
            ..Default::default()
        };
        let songs = vec![
            track("demo1", "Copper Skies", "Harbor Lights", 194_000),
            track("demo2", "Second Window", "Lantern Quartet", 243_000),
            track("demo3", "West of the Bridge", "Harbor Lights", 187_000),
            track("demo4", "Paper Satellites", "Small Hours", 213_000),
        ];
        let monitor = Device {
            name: "Studio Monitor".into(),
            id: Some("demo-speaker".into()),
            kind: "Speaker".into(),
            ..Default::default()
        };
        let laptop = Device {
            name: "Laptop".into(),
            id: Some("demo-computer".into()),
            is_active: true,
            kind: "Computer".into(),
            ..Default::default()
        };
        self.playback = Some(PlaybackState {
            is_playing: true,
            progress_ms: Some(27_000),
            item: Some(songs[0].clone()),
            device: Some(laptop.clone()),
            ..Default::default()
        });
        let dir = tab_folder.unwrap_or(std::path::Path::new("Demo"));
        let dirs = if scene == "ready" {
            vec![
                dir.join("Harbor Lights - Copper Skies.gp5"),
                dir.join("Small Hours - Paper Satellites.gp5"),
            ]
        } else {
            vec![dir.join("Harbor Lights - Copper Skies.gp5")]
        };
        self.library = Arc::new(LibraryIndex::new(dirs));
        if scene == "lookup" {
            self.choose_tab(&songs[1]);
        }
        if scene == "permission" {
            self.denied_scopes.insert("user-library-read");
        }
        self.view = Some(View::Liked);
        if scene == "order" {
            self.view = Some(View::Queue);
            let queue = crate::spotify::types::Queue {
                currently_playing: Some(songs[0].clone()),
                queue: [1, 0, 1, 3]
                    .into_iter()
                    .map(|i| Some(songs[i].clone()))
                    .collect(),
            };
            self.tracks = Some((View::Queue, queue_order::entries(queue, None)));
        }
        if scene == "queued" {
            let picked = songs[1].clone();
            self.view = Some(View::Search);
            self.browse.kind = SearchKind::Tracks;
            self.browse.query = "second".into();
            self.browse.submitted = Some(self.browse.query.clone());
            self.browse.results = Some(SearchResults {
                tracks: vec![picked.clone()],
                ..Default::default()
            });
            self.finish_enqueue("demo2".into(), picked.name, Ok(()));
        }
        self.browse.liked = Some(songs);
        self.browse.next_offset = Some(50);
        if scene == "devices" {
            self.browse.devices_open = true;
            self.browse.devices = Some(vec![laptop, monitor]);
        } else if scene == "search" {
            self.view = Some(View::Search);
            self.browse.query = "harbor".into();
            self.browse.kind = SearchKind::Artists;
            self.browse.submitted = Some(self.browse.query.clone());
            self.browse.results = Some(SearchResults {
                artists: vec![
                    SearchArtist {
                        id: "artist1".into(),
                        name: "Harbor Lights".into(),
                        ..Default::default()
                    },
                    SearchArtist {
                        id: "artist2".into(),
                        name: "Harbor Line Trio".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
        }
    }
}
