# TONE3000 and Spotify

Setting up the two online services the app can use. Both are optional: without them the app
loads `.nam`, `.wav` and Guitar Pro files from disk.

## TONE3000

The NAM Model and Cabinet pedals each have a **Browse TONE3000** button. It signs you in to
[TONE3000](https://www.tone3000.com) in the system browser (OAuth with PKCE and a redirect to
`http://127.0.0.1:47823/callback`), lets you pick a tone, and downloads the chosen model into the
pedal. Devices without a browser can sign in with a code at `tone3000.com/activate` instead.
Without TONE3000 you can still load any `.nam` or `.wav` file from disk with **Load .nam...** /
**Load IR...**.

Setup:

1. Create API keys in your TONE3000 account settings.
2. Set the **publishable** key in `TONE3000_CLIENT_ID`, either when building
   (`TONE3000_CLIENT_ID=... cargo build --release`) or when starting the app. Never put the secret
   key (`t3k_cs_...`) in the app.
3. If you register redirect URIs in the TONE3000 settings, add `http://127.0.0.1:47823/callback`.
   `TONE3000_REDIRECT_PORT` changes the port.

Downloads go to `<data dir>/guitar_virtual_amp/tone3000/models/<tone id>/`, next to a `.json` file
with the tone's creator and license. The sign-in session is in `tone3000/session.json`, readable
only by your user. Each tone keeps the license its creator chose (T3K, CC BY, CC BY-NC, ...), and
use of the API follows the [TONE3000 API terms](https://www.tone3000.com/api/terms): models are
downloaded only when you ask for one, and none are bundled with the app.

## Spotify

The **🎧 Spotify** page is a remote control for your Spotify app plus a bridge to your tabs.
Spotify's audio never goes through this app: the Web API doesn't provide it, and the
[Developer Policy](https://developer.spotify.com/policy) forbids mixing it with other audio,
synchronizing it with visual content and analysing it. That's also why the tab cursor doesn't
follow Spotify and tabs aren't downloaded from anywhere: they come from a folder of Guitar Pro
files you own ("Artist - Title.gp5" names match automatically).

Setup:

1. Create an app at the [Spotify developer dashboard](https://developer.spotify.com/dashboard)
   and tick **Web API**.
2. Add the redirect URI `http://127.0.0.1:47824/callback` exactly (Spotify refuses `localhost`).
   `SPOTIFY_REDIRECT_PORT` changes the port.
3. Put the **Client ID** in `SPOTIFY_CLIENT_ID`, when building or when starting the app (or in
   `[env]` of `.cargo/config.toml`). The app uses Authorization Code with PKCE, so there is no
   client secret.

Development-mode apps need a Premium owner and work for up to five users you add in the
dashboard. Playback control needs Premium, and the Spotify app must be open on some device.
Only playlists you own or collaborate on show their tracks (a Spotify rule). Daily Mixes and
artist radios don't show up at all: since November 2024 the Web API doesn't give Spotify's
algorithmic playlists to development-mode apps. To reach their songs, start one on Spotify and
open **▶ Fila atual** (the song playing and the next ones), or **🕘 Tocadas recentemente** (the
last 50 songs, filterable by where they were played from). A session from before these two
lists existed is asked to connect again, to grant the two extra permissions they need.

**⚡ Transcrever todas** above a list transcribes, one after another, its songs that have no tab
yet (needs yt-dlp). For each song it searches YouTube, takes the best-ranked video and uses the
transcription form's options. A song whose best video is more than 10 s longer or shorter than
on Spotify is skipped and listed at the end, to be picked by hand. The progress shows on the
Tabs page, and each new tab is linked to its Spotify track.

The session is in
`<data dir>/guitar_virtual_amp/spotify/session.json`, readable only by your user; **Desconectar**
deletes it, and [spotify.com/account/apps](https://www.spotify.com/account/apps) revokes access.
