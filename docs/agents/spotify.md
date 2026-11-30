# Spotify extras — agent/spotify

Scope: remote control of Spotify Connect and opt-in lookup of a player's own Guitar Pro files. No Spotify audio enters the app. No playback cursor sync, audio analysis, downloaded tablature, forced navigation, new crates or client secrets.

## Follow-up, 20:15 BRT — see repeated songs in the real queue order

**Up next → Queue order / Fila atual → Ordem da fila** is the default. It distinguishes the current song from numbered upcoming slots, preserves repetitions (including another occurrence of the current song), and opens the local tab for any occurrence only on a click. **Unique songs / Sem repetições** switches back to the original compact list and its existing actions. Both views use the same in-memory, account-bound queue response. The mode switch does not fetch, play, skip, enqueue or transfer anything.

Positions are one-based for the array returned by Spotify; the separate `currently_playing` item is never mistaken for slot 1. Episodes, local/unavailable items and nulls are not offered as playable songs, but still occupy their reported positions, so numbering may have gaps. The queue is a snapshot, refreshed on a track change or with **Refresh queue**, not a guarantee of what the remote player will actually play. Older in-flight reads cannot replace newer results.

Verification: `cargo check --release --locked --workspace --exclude guitar_android` passed. `cargo test --release --locked --workspace --exclude guitar_android queue_order -- --nocapture` passed **3/3** focused regression tests. One loopback queue GET returned 24 future slots repeating four tracks, one of them also current. The old projection showed the current song and only **3** future rows; the ordered view retained **24/24 future occurrences** and their exact slots (21 more visible), plus the separate current song. Two mode changes through egui and a local-tab open made **0 additional HTTP requests**. A second fixture leaves gaps at unusable slots: the displayed song positions were exactly 2, 4 and 6, with no invented current song. A third test delivered two refresh replies out of order and only the newest was shown.

## Follow-up, 19:56 BRT — queue a track without interrupting the current one

On **Liked Songs**, including **With local tabs**, and in **track search results**, **+ Queue / + Fila** sends that one track to the active Spotify Connect queue. **Play** remains the separate immediate-play action. A receipt names the track Spotify accepted. The row shows **Sending…** while pending, then **Added** for two seconds before the add action becomes available again. That confirmation stays visible at the point of interaction even if the page header has scrolled out of view. On phones, secondary actions for matched files are under **More / Mais**; **Open tab** stays one click. Artists can be played or browsed for tracks, but are not themselves queue items.

This uses the existing `user-modify-playback-state` permission, `POST /me/player/queue?uri=…`, one percent-encoded, validated track URI, no body, no new dependencies and no locally persisted queue. A single append is in flight at a time; transfers and duplicate submissions are disabled during the write. Expired/rejected credentials, Premium, restricted devices, missing active devices and Retry-After remain visible. Neither a dropped connection nor a 5xx is replayed automatically: the server may already have appended the track. Check **Up next** before explicitly retrying. There is no fallback that starts playing a song, switches devices or guesses a queue position. [Official endpoint](https://developer.spotify.com/documentation/web-api/reference/add-to-queue).

- Measurement: `cargo test --release --locked --workspace --exclude guitar_android enqueue -- --nocapture`. On the same deterministic four-song fixture (first song playing), the prior catalog UI only had an immediate-play path: **0** future tracks could be queued in-app while keeping the current song. Now choosing the other three in order produced **3 accepted adds from 3 initiating clicks, 0 other HTTP requests, and 0 changes to Now Playing**. Six extra clicks (three during held acknowledgments, three immediately after confirmation) produced 0 duplicates. Once the brief receipt expired, all four rows could be queued again. A second test starts paused, queues a search result and changes views while the response is held; the track stays paused and the receipt still names the selected result.
- All five focused tests passed (0.01 s test execution); the loopback server asserts method, exact encoded path, authorization and empty body. 204, 401 + refresh, 429 shared cooldown, Premium/no-device errors, 503 and a lost reply are covered. All fixtures are synthetic; this is not a claim about real playback latency.
- Snapshot protocol: run `spotify_extras` as below with output `../spotify-out/queue-shots/$lang`. The seventh `queued` scene shows **Copper Skies** still playing while the search result **Second Window** shows the acknowledged add both on its row and in the header. **56 distinct, nonblank PNGs** (7 scenes × 2 locales × 2 themes × 2 sizes), including eight queue receipts at desktop 1280×820 and phone 390×844. Both locale runs passed their in-viewport action and receipt assertions. The eight new views were visually inspected; see `../spotify-out/queue-overview.jpg`.
- Shipping build: `cargo check --release --locked --workspace --exclude guitar_android` and `cargo build --release --locked --workspace --exclude guitar_android` passed. Full release suite: `RUST_TEST_THREADS=4 cargo test --release --locked --workspace --exclude guitar_android` — **457 passed, 0 failed, 17 ignored** (2.36 s core test execution, including all five new enqueue cases). Live OAuth, a real Connect device, and an Android APK were not exercised.
- Limits: Premium and a usable Spotify Connect device are required. **Added** confirms a successful API reply, not the exact time Spotify will play the song. The earlier **Up next** browser grouped duplicate tracks; the 20:15 follow-up adds the exact reported slot order without changing enqueue behavior. Nothing here reads Spotify audio or drives the tab cursor.

## Follow-up, 19:36 BRT — find Liked Songs you can open now

On **Liked Songs**, choose **With local tabs / Com tab local**. The page narrows the loaded songs to ones with an existing linked or automatically matched Guitar Pro file, keeps Spotify's order, and shows how many of the loaded songs are ready. **Open tab** opens that file without starting or seeking either player. **All songs** restores the unfiltered list. **Load more** still requires a click; the filter itself makes no Spotify calls.

- The local index is shared read-only with one background matcher. An appended page only checks its new songs; settled frames do not re-match or stat files. A rescan, replaced first page, or changed manual link invalidates the result. Switching Spotify sources, switching back to All, or disconnecting cancels outstanding work. Nothing about the filter is saved on disk.
- A saved path that no longer exists does not qualify; if the user chose that arrangement manually, the filter does not silently substitute another. Repair the link under **All songs → Change**. External file changes are picked up on the next rescan or filter reopening.
- Measured with the same synthetic 250-song list in both modes: the exact same 15 openable files (10 filename matches and 5 manual links, last match at row 250) are offered in the same order. To inspect all candidates: **250 rows → 15 rows (94% fewer)**. This measures list size, not a claim about real listening behavior or time saved. A separate real-frame test covers a match by embedded metadata, a broken manual link, a deleted indexed file, both click-through paths and zero HTTP requests to a loopback listener.
- Reproduce the five focused tests: `cargo test --release --locked --workspace --exclude guitar_android ready_filter -- --nocapture`. They cover actual egui clicks, current manual links/metadata, paging, reauthorization-independent local work, original order, and cancellation with a worker reply deliberately held. The incremental check holds the first 50-song slice while another 50 arrive, then verifies the second job starts at index 50 and unchanged frames launch no new job.
- Latency protocol: `cargo test --release --locked --workspace --exclude guitar_android ready_filter_worker_latency -- --ignored --nocapture --test-threads=1`. Same 250 synthetic track keys and 20,000 preindexed path entries on both paths; 15 identical existing files, one warm-up, median of five. Synchronous local comparison and existence checks took **39.216 ms**; dispatching that work from the UI thread took **0.054 ms** and the result arrived in **41.066 ms**. The wall-clock time need not improve; the user can keep interacting while it runs.
- Render: the `spotify_extras` command below now includes a sixth scene, `ready`. In both English and Portuguese, the harness clicks the real filter, waits for exactly **2 of 4** loaded tracks, checks the other two are absent, and checks both Open tab buttons fit the viewport. Verified 48 distinct, nonblank PNGs in `../spotify-out/ready-shots/{en,pt}/`; read the eight new theme/size/locale views (`../spotify-out/ready-overview.jpg`). Desktop is 1280×820, phone 390×844.
- Final release build: `cargo build --release --locked --workspace --exclude guitar_android` passed. Full release suite: `RUST_TEST_THREADS=4 cargo test --release --locked --workspace --exclude guitar_android` — **452 passed, 0 failed, 17 ignored** (2.53 s core test time). All five new regression tests passed, including the 250-row comparison using generated GP5 files that are read back by the importer. The new ignored latency benchmark above passed separately. Both renderer runs exited 0. No live Spotify login or Android APK was exercised.
- The filter checks whether the candidate is a file, not whether a score parses successfully; it never decodes every tab as a side effect of browsing. Local folder permissions, network mounts, and files moving after a check can still affect an eventual Open tab. The scan is on-demand and session-only.

## What shipped in the first pass

- Baseline (319ac4c): playlists, queue, recent, current device name, transport and a filename/metadata-based local library index existed. No Liked Songs endpoint/view, catalog search or transfer command/picker. The old session check took the same mutex as a blocking token refresh. The current-track tab button had no way to link a file unless the song was also in a list.
- Web API: one 50-slot Liked Songs page per request, read-only `user-library-read` consent, typed track/artist search (10 per submission), one-device transfers preserving paused/playing state. A 429 immediately returns the wait to the caller and gates requests from all client clones. A refresh never holds the UI-facing session mutex over HTTP.
- Page: signed-in users can choose Liked Songs, search tracks/artists on submit, play results (or drill from an artist into track search), and transfer the existing playback session without forcing Play. Phones get a single source selector. The current-track card and the two new result views use only local tab actions: open the suggested/remembered tab, or choose a different indexed file (including on Android). No clipboard, browser search or transcription is involved in this lookup. Manual choices bind to the track that opened the dialog, not a later song.
- Library performance: same exact matches for 20 queries over 20,000 synthetic paths. Pinned Rust 1.100.0, one warm-up, median of five optimized passes, baseline `319ac4c` vs this branch: **363.350 ms → 10.805 ms per 20 queries** (18.17 → 0.54 ms/query, 33.6×). Under heavier laptop contention an earlier repeat with Rust 1.100.1 was 1,378.464 → 25.839 ms. The change moves title/artist tokenization out of the per-file scoring loop; it does not change scores. See `spotify_library_lookup_latency` for the exact corpus and timed region.
- Recovery/privacy: the live Retry-After countdown suppresses poll workers; re-consent gates only the missing view. A suggestion hidden for one song stays hidden across polls and returns for the next track. Explicit Disconnect clears the account's links, cached artwork, metadata and tokens but leaves all tab files alone. Refresh/expiry cannot resurrect an old login. Settings/session I/O failures are visible.
- Snapshot harness ready: `spotify_extras` seeds fictional Liked Songs, artist search, devices, a local-only picker and a scope-upgrade view. It runs with no client/HTTP and generates an original valid GP5 in scratch for the manual-link/reopen exercise.
- Verified with synthetic temporary sessions: 48 targeted tests passed, including real HTTP framing on loopback and real egui hit-testing. One opt-in lookup benchmark was ignored by that run and passed separately. No real account, credentials, audio or catalog material was used.

## Verification and measurements

From the worktree, with Rust 1.100.0 and ALSA development files on Linux:

```sh
CARGO_BUILD_JOBS=6 cargo check --release --locked --workspace --exclude guitar_android
CARGO_BUILD_JOBS=6 cargo test --release --locked --workspace --exclude guitar_android spotify
cargo test --release --workspace --exclude guitar_android spotify_library_lookup_latency -- --ignored --nocapture --test-threads=1
```

- Check passed. The filtered suite ran 48 passed / 0 failed / 1 ignored (1.06 s, excluding compilation). The 50-slot saved-tracks request at offset 50 receives eight raw entries, shows one playable track, and next asks for offset 58, not 51. A wholly unavailable page can still advance. The overfull synthetic search responses return exactly 10 tracks or 10 artists, never both; tests assert encoded query, method, path and JSON body on the wire.
- Two concurrent rejected tokens cause one refresh. After a second rejection the saved mock session is gone; disconnect while a refresh is held cannot recreate it. A 429 with an 8 s wait causes zero subsequent HTTP calls from two other operations; an omitted/invalid wait defaults to 30 s. Five egui frames complete while the mock holds a search response open; releasing a 429 produces the visible countdown and suppresses further poll workers.
- The committed performance test was also run directly from the just-built test executable with `--exact shared::tab::library::tests::spotify_library_lookup_latency --ignored --nocapture --test-threads=1`: 20/20 exact matches in **14.596 ms** median (20k cached file paths, index construction excluded). This test measures our local file matching, not Spotify or a user's listening activity.
- Android dependency resolution: `cargo metadata --locked --offline --format-version 1 --filter-platform aarch64-linux-android`; a traversal from `guitar_android` reached 376 packages, including core and neither `rfd` nor `midir`. The native file dialog is desktop-gated; the in-app indexed-file selector isn't. No Android SDK/NDK or `cargo-apk` on this host; no APK/device run claimed.
- Workspace release build passed on the shipping source (`d437e0a`). Full suite: `RUST_TEST_THREADS=4 cargo test --release --locked --workspace --exclude guitar_android`: 447 passed / 0 failed / 16 ignored (2.83 s of core test execution), with all desktop targets and doc tests completing. The targeted benchmark above is one of the 16.
- Both locale runs of the offscreen harness passed, including a scratch settings reload after linking a file and opening the generated original GP5 in the real Tabs page. Rendered 40 PNGs outside git: five scenes (`liked`, `search`, `devices`, `lookup`, `permission`) × 2 locales × 2 themes × 2 sizes (1280×820 and 390×844). The harness checks each scene's action is in the viewport, wide Play buttons share a column, and phone search/lookup inputs have at least a 44-point touch height. The final PNGs were read and inspected, checked for exact dimensions/nonblank pixels, and had 40 distinct SHA-256 values.
- Pixel protocol (Pillow, English desktop Liked scene): in the dark image, take the first horizontal run of 10 button-fill pixels `(58,58,64)` at `x >= 475` on `y = 400,454,508,562`. The four Play buttons went from `[492,504,512,492]` (20 px drift) to `[797,797,797,797]` (0 px). For the first artist/detail line, crop `(392,398,485,413)`, take the modal RGB as background and the strongest contrasting glyph pixel using the WCAG sRGB luminance ratio. The dark sample improved from 2.70:1 to 7.30:1; the final light sample is 5.28:1. These are checks of this text sample, not a whole-app accessibility certification.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=6
cargo build --release --locked --workspace --exclude guitar_android
cargo build --release --locked --manifest-path tools/ui_snapshots/Cargo.toml \
  --config 'profile.release.package.ash.opt-level=0' --config 'profile.release.package.naga.opt-level=1'
# On this Linux machine: offscreen Mesa lavapipe, not the shared research GPU.
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan LP_NUM_THREADS=2
for lang in en pt; do
  GVA_SNAPSHOT_LANG="$lang" ./target/release/ui_snapshots "../spotify-out/shots/$lang" spotify_extras
done
```

Build environment: the laptop's preseeded release artifacts use Rust 1.100.0 and the installed runtime lacked `alsa.pc`. Verification used a private 1.100.0 minimal toolchain and `libasound2-dev:amd64=1.2.15.3-1ubuntu1.2` extracted in scratch, with `PKG_CONFIG_PATH`, `CPATH` and `LIBRARY_PATH` pointed there. No system package, global toolchain selection, git config, credentials or app settings were changed.

To repeat the paired baseline without touching another checkout or needing a live account, this compiles the unchanged lookup code from each revision with the body of the same committed benchmark. On this host with Rust 1.100.0 this exact replay gave 573.375 vs 15.447 ms (37.1×); wall time varies with the other agents' CPU load. No settings were tuned on these items.

```sh
python3 - <<'PY'
import pathlib, subprocess, tempfile
f = 'guitar_core/src/shared/tab/library.rs'
def source(rev): return subprocess.check_output(['git','show',f'{rev}:{f}'],text=True)
bench = source('1a98515').split('fn spotify_library_lookup_latency() {',1)[1].split('\n    }\n',1)[0]
for rev in ['319ac4c','1a98515']:
    s = source(rev)
    code = ('use std::path::PathBuf; #[derive(Clone)] pub struct TabInfo { pub title:String, pub artist:String }\n'
            + s[s.index('fn fold_char'):s.index('/// Song title and artist stored')]
            + s[s.index('/// Library files with their names'):s.index('/// Tab files that fit the song')]
            + 'fn main() {' + bench + '\n}')
    with tempfile.TemporaryDirectory() as d:
        rs = pathlib.Path(d)/'bench.rs'; exe = rs.with_suffix(''); rs.write_text(code)
        subprocess.run(['rustc','-O','--edition=2024',rs,'-o',exe],check=True)
        print(rev,subprocess.check_output([exe],text=True).strip())
PY
```

## Handoff / next checks

- First-pass evidence on this machine: `~/gva_agents/spotify-out/shots/{en,pt}/`, `before-layout/`, and `verify-contact-{en,pt}.jpg`; logs are `ship-build.log` and `ship-tests.log`. Earlier filter follow-up: `ready-shots/{en,pt}/`, `ready-overview.jpg`, `ready-latency.log`, `ready-final-build.log`, and `ready-final-suite.log`. Latest queue evidence: `queue-shots/{en,pt}/`, `queue-overview.jpg`, `queue-final-targeted.log`, `queue-final-build.log`, and `queue-final-suite.log` in the same out directory. Nothing was pushed and no image, binary or recording is in the commits.
- No remaining offline implementation task. On an allow-listed Premium account, the useful follow-up is a real OAuth/Connect smoke test: open Liked Songs from an old login, grant the library scope directly (no disconnect needed), transfer a paused track between two devices, and choose a tab as the track changes. On an Android SDK/NDK host, run `cargo apk build -p guitar_android`. Neither real-account behavior nor an APK was exercised here.

## Release / merge notes

Suggested CHANGELOG: “Spotify: browse paged Liked Songs, filter to songs with a Guitar Pro tab on disk, search tracks or artists, queue individual tracks without interrupting playback, inspect repeat occurrences in their reported queue positions, and move playback between Spotify Connect devices. Open or manually link your own Guitar Pro tab when the song changes. Older accounts can grant the new library permission without losing queue/recent access.”

ROADMAP status: the four requested Spotify extras are implemented. Automatic navigation and cursor/audio synchronization are intentionally not features. Playback requires Spotify Premium and an available Connect device. Device IDs are short-lived: the picker re-reads them on opening; no destination is saved in settings. Polling remains limited to the visible Spotify page. The new Liked/Search lists have only local tab actions, not the legacy playlist transcription workflow.

Promo scene to add: silent synthetic Spotify Connect page; choose Liked Songs, click **With local tabs** to reduce four songs to two, and explicitly open either original GP5. In a separate shot, search for a second track and click **+ Queue**; keep the Now Playing card visible beside the named receipt, open **Up next** to see a repeated title in two numbered slots. Compare **Unique songs**, then show Devices as a separate shot. Cut to the independent Tabs page; no Spotify recording, timed cursor, or scoring.

Small shared-file edits: a read-only path iterator and query preprocessing in `shared/tab/library.rs`; a fallible variant of the existing atomic settings save in `shared/settings.rs` (no new settings format); an account-scoped thumbnail-cache hook in `frontend/ui/tone3000.rs` (TONE3000 retains its original cache); one `AudioApp` snapshot entry point plus the opt-in `tools/ui_snapshots` scene. No shared roadmap, changelog, paper, dependency or lockfile changes.

API references checked (public docs only): [policy](https://developer.spotify.com/policy), [saved tracks](https://developer.spotify.com/documentation/web-api/reference/get-users-saved-tracks), [search](https://developer.spotify.com/documentation/web-api/reference/search), [available devices](https://developer.spotify.com/documentation/web-api/reference/get-a-users-available-devices), [transfer playback](https://developer.spotify.com/documentation/web-api/reference/transfer-a-users-playback). Transfer sends exactly one opaque ID and omits `play`, which preserves the current playback state. No player command is sent *as part of* opening a tab.
