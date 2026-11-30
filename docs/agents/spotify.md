# Spotify extras — agent/spotify

Scope: remote control of Spotify Connect and opt-in lookup of a player's own Guitar Pro files. No Spotify audio enters the app. No playback cursor sync, audio analysis, downloaded tablature or forced navigation is being added. No new crates or client secrets.

## Progress

- Baseline (319ac4c): playlists, queue, recent, current device name, transport and a filename/metadata-based local library index existed. No Liked Songs endpoint/view, catalog search or transfer command/picker. The old session check took the same mutex as a blocking token refresh. The current-track tab button had no way to link a file unless the song was also in a list.
- Web API: one 50-slot Liked Songs page per request, read-only `user-library-read` consent, typed track/artist search (10 per submission), one-device transfers preserving paused/playing state. A 429 immediately returns the wait to the caller and gates requests from all client clones. A refresh never holds the UI-facing session mutex over HTTP.
- Verification in progress: new local loopback HTTP tests use synthetic, temporary sessions. No real account, credentials, audio or catalog material required. Full workspace and offline render results will be recorded below.
