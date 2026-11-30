# Releasing

How a version of Guitar Virtual Amp goes from `main` to the download page.

## What a release contains

`.github/workflows/release.yml` builds these files and attaches them to a GitHub release. The
names have no version in them, so `https://github.com/Breno-de-Angelo/guitar_virtual_amp/releases/latest/download/<name>`
always points at the newest release. The download page (`site/`) links there.

| File | Built on | How |
|---|---|---|
| `guitar-virtual-amp-windows-x64-setup.exe` | `windows-latest` | `cargo packager --formats nsis`: per-user install, Start menu entry, uninstaller |
| `guitar-virtual-amp-macos-universal.dmg` | `macos-latest` | arm64 + x86_64 builds joined with `lipo`, `cargo packager --formats app`, ad-hoc `codesign`, `hdiutil` |
| `guitar-virtual-amp-linux-x86_64.AppImage` | `ubuntu-22.04` | `cargo packager --formats appimage` |
| `guitar-virtual-amp-linux-amd64.deb` | `ubuntu-22.04` | `cargo packager --formats deb` |
| `guitar-virtual-amp-android.apk` | `ubuntu-latest` | `cargo apk build --release`, signed with the release key (only when the key secrets exist) |
| `SHA256SUMS.txt` | | `sha256sum` of all of the above |

The release notes are the version's section of `CHANGELOG.md`. The packaging settings (name,
identifier, icons, .deb dependencies, macOS microphone permission, NSIS install mode) are in
`[package.metadata.packager]` of `guitar_desktop/Cargo.toml`; the Android ones in
`[package.metadata.android]` of `guitar_android/Cargo.toml`. If you rename a file, change it
in `release.yml`, in `ASSETS` of `site/assets/js/site.js` and in the links of `site/index.html`.

## One version for everything

The version lives once, in `[workspace.package]` of the root `Cargo.toml`; every crate uses
`version.workspace = true`. The installers, the .deb, the macOS bundle, the APK's
`versionName`/`versionCode` (computed by cargo-apk) and the About line on the Settings page
all read it. Don't edit it by hand: `scripts/release.py` changes it, Cargo.lock and the
changelog together.

Versions follow [SemVer](https://semver.org/). A suffix (`0.2.0-beta.1`) makes a prerelease,
which GitHub's "latest" (and so the download page) skips.

## Making a release

1. While working, add what changed under `## [Unreleased]` in `CHANGELOG.md`, in the user's
   words (Added / Changed / Fixed).
2. On an up-to-date, clean `main`:
   ```bash
   python3 scripts/release.py 0.2.0 --dry-run   # check, and preview the notes
   python3 scripts/release.py 0.2.0             # bump, date the changelog, commit, tag
   git push --atomic origin main v0.2.0
   ```
   The script refuses uncommitted changes in `Cargo.toml`, `Cargo.lock` or `CHANGELOG.md`, another branch, an existing tag, a version that isn't
   newer than the last tag, and an empty Unreleased section. Nothing is pushed until you push.
3. The tag starts **Release** in GitHub Actions. It checks that the tag matches `Cargo.toml`,
   runs the CI tests (`ci.yml`), builds the five packages in parallel, then publishes the
   release. It's created as a draft and published only after every file is uploaded, so a
   failed upload never leaves a half-empty public release. A failure anywhere publishes
   nothing: fix it, then re-run the failed jobs, or delete the tag and tag again.

To try the builds without publishing, run **Actions › Release › Run workflow** on any
branch: the packages come out as workflow artifacts.

To undo a tag you haven't pushed: `git tag -d v0.2.0 && git reset --soft HEAD~1`.

## Android signing key (once)

Android only updates an installed app with an APK signed by the same key, so the key must
stay the same for every release, and must stay out of the repository (the debug keystore in
`guitar_android/Cargo.toml` is for local builds only). Without the two secrets below,
releases skip the APK and the workflow logs a warning.

```bash
keytool -genkeypair -keystore gva-release.p12 -storetype PKCS12 -alias release \
  -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Breno de Angelo"
base64 -w0 gva-release.p12 | gh secret set ANDROID_KEYSTORE_BASE64
gh secret set ANDROID_KEYSTORE_PASSWORD        # the password you just chose
```

Keep `gva-release.p12` and its password backed up somewhere safe: losing them means users
have to uninstall the app to install a new version. The keystore must hold one key, with the
same password as the store (PKCS12 always does), because cargo-apk only passes the store
password (`CARGO_APK_RELEASE_KEYSTORE_PASSWORD`).

## Signing and notarization (not set up)

The Windows installer and the macOS app aren't signed with paid certificates, so Windows
SmartScreen and macOS Gatekeeper warn on first launch; the download page explains the clicks.
The macOS bundle gets an ad-hoc signature, which turns the "app is damaged" error of unsigned
downloads into the normal "Open Anyway" path. Removing the warnings needs:

- macOS: an Apple Developer ID (99 USD/year), then `codesign` with that identity
  (`signing-identity` in `[package.metadata.packager.macos]`) and `xcrun notarytool submit`.
- Windows: an OV/EV code-signing certificate or Azure Trusted Signing, through
  `[package.metadata.packager.windows] sign-command`.

## The download page

`site/` is a static page (no build step) deployed to
`https://breno-de-angelo.github.io/guitar_virtual_amp/` by `.github/workflows/pages.yml` on
every push to `main` that touches it. It reads the latest release from the GitHub API to show
the version and file sizes; without the API (rate limit, no JavaScript) the links still work.

- Colors: `site/assets/css/site.css` copies the app's palette (`frontend::style`). The test
  `style::tests::site_colors_match_the_palette` fails when they differ, so change both.
- Text: English is in `index.html`, Portuguese in `site/assets/js/i18n.js`, key by key.
- Screenshots: rendered from the real app.
  ```bash
  cd tools/ui_snapshots
  cargo run -- /tmp/site_en site
  GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/site_pt site
  cd ../.. && python3 scripts/make_site_images.py /tmp/site_en /tmp/site_pt
  ```
  The tab shot needs a SoundFont (`GVA_SNAPSHOT_SOUNDFONT`, default
  `~/.cache/gva_promo/GeneralUser-GS.sf2`) and uses an original tune written by the tool.
- Tour video (`site/assets/video/`, also linked from the README): render it with
  `cd tools/promo_video && cargo run`, then
  `ffmpeg -i out/guitar_virtual_amp.mp4 -c copy -movflags +faststart ../../site/assets/video/tour.mp4`
  (faststart lets the browser play it while it downloads). The poster is
  `site/assets/video/tour-poster.webp`, and `docs/tour.png` is the same frame with a play button
  for the README.
- Icons: `python3 scripts/render_icons.py` (needs `cargo install resvg` and Pillow) redraws
  the app icon and writes every size for the packages, the Android launcher and the site.
- Preview locally: `python3 -m http.server -d site 8000` (the 404 page's links assume the
  `/guitar_virtual_amp/` prefix of GitHub Pages).
