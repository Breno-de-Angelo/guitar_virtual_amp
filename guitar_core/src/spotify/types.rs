//! Response types, limited to the fields the app uses. Unknown fields are
//! ignored and most fields are optional, since Spotify omits or nulls
//! fields depending on the market, the item type and the app's access mode.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Image {
    #[serde(default, deserialize_with = "null_as_default")]
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
}

/// Smallest image at least `min_px` wide (Spotify lists them large first),
/// or the last one if none is that big.
pub fn pick_image(images: &[Image], min_px: u32) -> Option<&str> {
    let mut usable = images.iter().filter(|i| !i.url.is_empty());
    usable.clone()
        .filter(|i| i.width.is_none_or(|w| w >= min_px))
        .min_by_key(|i| i.width.unwrap_or(u32::MAX))
        .or_else(|| usable.next_back())
        .map(|i| i.url.as_str())
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ExternalUrls {
    #[serde(default)]
    pub spotify: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Paging<T> {
    #[serde(default = "Vec::new", deserialize_with = "null_as_default")]
    pub items: Vec<T>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub total: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct User {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ItemsRef {
    #[serde(default)]
    pub total: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub uri: String,
    #[serde(default)]
    pub owner: Option<User>,
    #[serde(default)]
    pub collaborative: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
    #[serde(default)]
    pub external_urls: ExternalUrls,
    /// Track count (`items` since February 2026, formerly `tracks`).
    #[serde(default)]
    pub items: Option<ItemsRef>,
}

impl Playlist {
    pub fn track_count(&self) -> Option<u32> {
        self.items.as_ref().and_then(|i| i.total)
    }

    /// Spotify only returns the tracks of playlists the user owns or
    /// collaborates on.
    pub fn tracks_readable_by(&self, user_id: &str) -> bool {
        self.collaborative || self.owner.as_ref().is_some_and(|o| o.id == user_id)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Artist {
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Album {
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "non_null_items")]
    pub images: Vec<Image>,
}

/// One Web API search type per request (development-mode limit: 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchKind {
    Tracks,
    Artists,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct SearchArtist {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "non_null_items")]
    pub images: Vec<Image>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub external_urls: ExternalUrls,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub artists: Vec<SearchArtist>,
}

#[derive(Default, Deserialize)]
pub(crate) struct SearchPage {
    pub tracks: Option<Paging<Option<Track>>>,
    pub artists: Option<Paging<Option<SearchArtist>>>,
}

#[derive(Default, Deserialize)]
pub(crate) struct SavedTrack {
    pub track: Option<Track>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub is_local: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LikedPage {
    pub tracks: Vec<Track>,
    /// Offset in the *unfiltered* library, not the number of visible tracks.
    pub next_offset: Option<u32>,
}

/// A track (or, for `kind == "episode"`, a podcast episode, which the app
/// ignores).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Track {
    /// `None` for local files.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub uri: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub duration_ms: u64,
    #[serde(default, deserialize_with = "non_null_items")]
    pub artists: Vec<Artist>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub album: Album,
    #[serde(default, deserialize_with = "null_as_default")]
    pub external_urls: ExternalUrls,
    #[serde(default, deserialize_with = "null_as_default")]
    pub is_local: bool,
    /// Present when the market/availability check was made by Spotify.
    pub is_playable: Option<bool>,
    #[serde(rename = "type", default, deserialize_with = "null_as_default")]
    pub kind: String,
}

impl Track {
    pub fn artist_names(&self) -> Vec<String> {
        self.artists.iter().map(|a| a.name.clone()).collect()
    }

    pub fn artists_label(&self) -> String {
        self.artist_names().join(", ")
    }

    pub fn is_playable_track(&self) -> bool {
        self.kind == "track"
            && !self.is_local
            && self.is_playable != Some(false)
            && self.id.as_deref().is_some_and(|id| !id.trim().is_empty())
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PlaylistItem {
    /// `None` when the track is unavailable.
    #[serde(default)]
    pub item: Option<Track>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Device {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub is_active: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub is_restricted: bool,
    #[serde(rename = "type", default, deserialize_with = "null_as_default")]
    pub kind: String,
}

impl Device {
    /// Connect IDs are opaque (not Spotify catalog IDs). A restricted
    /// device can be displayed, but does not accept playback commands.
    pub fn transferable(&self) -> bool {
        !self.is_restricted && self.id.as_deref().is_some_and(|id| !id.trim().is_empty())
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Devices {
    #[serde(default, deserialize_with = "non_null_items")]
    pub devices: Vec<Device>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PlaybackState {
    #[serde(default)]
    pub device: Option<Device>,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub progress_ms: Option<u64>,
    /// Track or episode; `None` during ads or when nothing is loaded.
    #[serde(default)]
    pub item: Option<Track>,
    /// What it's playing from (playlist, album, artist...); `None` for
    /// single tracks.
    #[serde(default)]
    pub context: Option<Context>,
}

/// Where a song is played from.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Context {
    /// `playlist`, `album`, `artist`, `collection` (liked songs)...
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub uri: String,
}

impl Context {
    /// The ID in `spotify:<kind>:<id>` when the URI has that form.
    pub fn id(&self) -> Option<&str> {
        let mut parts = self.uri.split(':');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some("spotify"), Some(_), Some(id), None) if !id.is_empty() => Some(id),
            _ => None,
        }
    }

    pub fn is_liked_songs(&self) -> bool {
        self.kind == "collection" || self.uri.ends_with(":collection")
    }
}

/// `GET /me/player/queue`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Queue {
    #[serde(default)]
    pub currently_playing: Option<Track>,
    /// Keep empty slots until *after* numbering: an unavailable entry or
    /// podcast must not shift the positions of the songs following it.
    #[serde(default, deserialize_with = "null_as_default")]
    pub queue: Vec<Option<Track>>,
}

impl Queue {
    /// Position zero is `currently_playing`, never inferred from the first
    /// upcoming song. Positive positions are one-based raw Spotify slots.
    pub fn positioned_tracks(self) -> impl Iterator<Item = (usize, Track)> {
        std::iter::once(self.currently_playing).chain(self.queue).enumerate()
            .filter_map(|(slot, item)| Some((slot, item.filter(Track::is_playable_track)?)))
    }
    /// The song playing, then the ones queued, songs only and each once
    /// (with repeat on, Spotify fills the queue with the same songs again).
    pub fn tracks(self) -> Vec<Track> {
        let mut seen = std::collections::HashSet::new();
        self.positioned_tracks()
            .map(|(_, track)| track)
            .filter(|t| seen.insert(t.id.clone()))
            .collect()
    }
}

/// One entry of `GET /me/player/recently-played`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PlayHistory {
    pub track: Track,
    #[serde(default)]
    pub played_at: String,
    #[serde(default)]
    pub context: Option<Context>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct Named {
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ErrorDetail {
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// OAuth errors from the accounts service use a different shape.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct OAuthErrorBody {
    pub error: String,
    #[serde(default)]
    pub error_description: Option<String>,
}

/// A null list (or null entries inside it) needn't hide the other metadata.
fn non_null_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let items = Option::<Vec<Option<T>>>::deserialize(deserializer)?;
    Ok(items.unwrap_or_default().into_iter().flatten().collect())
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_page_parses_with_nulls_and_new_items_field() {
        let json = r#"{
            "items": [
                {"id": "37i9dQZF1DXcBWIGoYBM5M", "name": "Rock", "uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
                 "owner": {"id": "breno", "display_name": "Breno"}, "collaborative": false,
                 "images": null, "external_urls": {"spotify": "https://open.spotify.com/playlist/x"},
                 "items": {"href": "https://api.spotify.com/v1/playlists/x/items", "total": 12},
                 "public": true, "snapshot_id": "abc", "type": "playlist"}
            ],
            "next": null, "total": 1, "limit": 50, "offset": 0
        }"#;
        let page: Paging<Playlist> = serde_json::from_str(json).unwrap();
        let playlist = &page.items[0];
        assert_eq!(playlist.track_count(), Some(12));
        assert!(playlist.images.is_empty());
        assert!(playlist.tracks_readable_by("breno"));
        assert!(!playlist.tracks_readable_by("someone_else"));
    }

    #[test]
    fn playlist_items_parse_tracks_episodes_and_unavailable_entries() {
        let json = r#"{
            "items": [
                {"added_at": "2024-01-01T00:00:00Z", "is_local": false, "item": {
                    "id": "4uLU6hMCjMI75M1A2tKUQC", "name": "Back In Black", "uri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC",
                    "duration_ms": 255493, "type": "track", "is_local": false,
                    "artists": [{"name": "AC/DC", "id": "x"}],
                    "album": {"name": "Back In Black", "images": [{"url": "https://i.scdn.co/image/a", "width": 640, "height": 640}]},
                    "external_urls": {"spotify": "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"}}},
                {"item": {"id": "ep1", "name": "A podcast", "uri": "spotify:episode:ep1", "type": "episode"}},
                {"item": null}
            ],
            "next": "https://api.spotify.com/v1/playlists/x/items?offset=50&limit=50"
        }"#;
        let page: Paging<PlaylistItem> = serde_json::from_str(json).unwrap();
        assert_eq!(page.items.len(), 3);
        let track = page.items[0].item.as_ref().unwrap();
        assert!(track.is_playable_track());
        assert_eq!(track.artists_label(), "AC/DC");
        assert!(!page.items[1].item.as_ref().unwrap().is_playable_track());
        assert!(page.items[2].item.is_none());
        assert!(page.next.is_some());
    }

    #[test]
    fn playback_state_parses() {
        let json = r#"{"device": {"id": "d1", "name": "Celular", "is_active": true, "type": "Smartphone"},
            "is_playing": true, "progress_ms": 1200, "currently_playing_type": "track",
            "item": {"id": "t", "name": "One", "uri": "spotify:track:t", "type": "track", "artists": [], "album": {"name": "x", "images": []}}}"#;
        let state: PlaybackState = serde_json::from_str(json).unwrap();
        assert!(state.is_playing);
        assert_eq!(state.device.unwrap().name, "Celular");
        assert_eq!(state.item.unwrap().name, "One");
    }

    #[test]
    fn playback_context_parses() {
        let json = r#"{"is_playing": true, "context": {"type": "playlist", "uri": "spotify:playlist:37i9dQZF1E39vTG3GurFPW",
            "href": "https://api.spotify.com/v1/playlists/37i9dQZF1E39vTG3GurFPW", "external_urls": {}}, "item": null}"#;
        let state: PlaybackState = serde_json::from_str(json).unwrap();
        let context = state.context.unwrap();
        assert_eq!(context.kind, "playlist");
        assert_eq!(context.id(), Some("37i9dQZF1E39vTG3GurFPW"));
        assert!(!context.is_liked_songs());
        let liked = Context { kind: "collection".into(), uri: "spotify:user:breno:collection".into() };
        assert!(liked.is_liked_songs());
        assert_eq!(liked.id(), None);
    }

    #[test]
    fn queue_lists_songs_once_starting_with_the_current_one() {
        let json = r#"{
            "currently_playing": {"id": "a", "name": "A", "uri": "spotify:track:a", "type": "track"},
            "queue": [
                {"id": "b", "name": "B", "uri": "spotify:track:b", "type": "track"},
                {"id": "ep", "name": "Podcast", "uri": "spotify:episode:ep", "type": "episode"},
                {"id": "a", "name": "A", "uri": "spotify:track:a", "type": "track"},
                {"id": "c", "name": "C", "uri": "spotify:track:c", "type": "track"},
                {"id": "b", "name": "B", "uri": "spotify:track:b", "type": "track"}
            ]
        }"#;
        let queue: Queue = serde_json::from_str(json).unwrap();
        let names: Vec<String> = queue.tracks().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["A", "B", "C"]);
        let empty: Queue = serde_json::from_str(r#"{"currently_playing": null, "queue": null}"#).unwrap();
        assert!(empty.tracks().is_empty());
    }

    #[test]
    fn recently_played_parses_with_and_without_context() {
        let json = r#"{"items": [
            {"track": {"id": "t", "name": "One", "uri": "spotify:track:t", "type": "track", "duration_ms": 1000},
             "played_at": "2026-11-29T20:00:00.000Z",
             "context": {"type": "playlist", "uri": "spotify:playlist:37i9dQZF1E39vTG3GurFPW"}},
            {"track": {"id": "u", "name": "Two", "uri": "spotify:track:u", "type": "track"},
             "played_at": "2026-11-29T19:55:00.000Z", "context": null}
        ], "next": null, "cursors": {"after": "1", "before": "0"}, "limit": 50}"#;
        let page: Paging<PlayHistory> = serde_json::from_str(json).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].track.name, "One");
        assert_eq!(page.items[0].context.as_ref().unwrap().kind, "playlist");
        assert!(page.items[1].context.is_none());
    }

    #[test]
    fn picks_the_smallest_image_that_is_big_enough() {
        let images = vec![
            Image {
                url: "big".into(),
                width: Some(640),
            },
            Image {
                url: "mid".into(),
                width: Some(300),
            },
            Image {
                url: "small".into(),
                width: Some(64),
            },
        ];
        assert_eq!(pick_image(&images, 60), Some("small"));
        assert_eq!(pick_image(&images, 100), Some("mid"));
        assert_eq!(pick_image(&images, 1000), Some("small"));
        assert_eq!(pick_image(&[], 10), None);
    }
}
