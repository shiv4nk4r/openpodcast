# OpenPodcast

[![CI](https://github.com/shiv4nk4r/openpodcast/actions/workflows/ci.yml/badge.svg)](https://github.com/shiv4nk4r/openpodcast/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![GitHub release](https://img.shields.io/github/v/release/shiv4nk4r/openpodcast)](https://github.com/shiv4nk4r/openpodcast/releases)

OpenPodcast is a desktop studio for remote interviews on Windows and macOS. One host can invite up to three guests. Each person records locally, then sends their tracks to the host. The live preview and the full-quality tracks have separate capture paths.

**License:** [MIT](LICENSE) · **Site:** [shiv4nk4r.github.io/openpodcast](https://shiv4nk4r.github.io/openpodcast/) · **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md) · **Code signing:** [CODE_SIGNING.md](CODE_SIGNING.md) · **Security:** [SECURITY.md](SECURITY.md)

## Record an episode

1. Open the app on each computer. Select your microphone, camera and output, then test your microphone. The host chooses the recording quality. The default is 1080p at 30 fps. Requests up to 4K and 60 fps depend on the camera and system.
2. Select **Open studio** and copy the invite. Share the ticket privately. It contains the studio password. Guests select **Join with invite** and paste the ticket into their app.
3. Admit guests before starting. OpenPodcast uses iroh for peer connections and can use public relays when a direct connection is unavailable.
4. Start recording. The microphone control mutes both live audio and the local WAV. Screen sharing changes the live preview only. The camera track continues to follow the camera control.
5. After stopping, keep the host studio open until all guest tracks arrive. The host verifies the files before marking them complete. Guests can resume interrupted transfers from **Past recordings** while the same host studio is open. Use matching builds on both ends for verified transfers.
6. Open **Past recordings** to search by title or participant. Select the thumbnail to review the take. Use the timeline to seek, or focus it and press the arrow keys to move five seconds. **Export timeline** produces XML for Premiere, OTIO for Resolve and FCPXML for Final Cut.

## Storage and editing

OpenPodcast stores metadata in SQLite and saves media under `Recordings` in the configured folder. The original audio and video files stay on disk. New sessions store timing offsets in `sync.json`. Older recordings with silence already added to their WAV tracks are supported. A `.part` file indicates an incomplete transfer.

The primary workflow is local recording, playback and timeline export. The source includes a separate editor route, caption engines and Google Drive commands. The current recordings screen opens playback, and the settings screen does not offer Drive or AI configuration.

## Develop and test

Use Node.js 22.19 or later, stable Rust and the Tauri 2 platform prerequisites. The desktop development command prepares the bundled FFmpeg binary.

```bash
npm ci
npm test
npm run build
npm run tauri dev
```

For native checks, prepare the FFmpeg sidecar and run the Rust tests from the project root.

```bash
npm run fetch-ffmpeg
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked
```

The optional network test needs access to iroh relays. Run it with `cargo test --manifest-path src-tauri/Cargo.toml --lib host_guest_iroh_hello -- --ignored`.

## Build installers

```bash
npm run tauri build
```

Outputs `.dmg` / Windows installers under `src-tauri/target/release/bundle/`.

### GitHub Releases (macOS + Windows)

Push a version tag (or run the **Release** workflow manually). CI builds both platforms and attaches installers to a **draft** release:

```bash
# bump version in package.json + src-tauri/tauri.conf.json first
git tag v0.1.0
git push origin v0.1.0
```

Then open the draft at `https://github.com/shiv4nk4r/openpodcast/releases`, check the assets, and click **Publish**.

| Asset | Platform |
| --- | --- |
| `OpenPodcast_*_aarch64.dmg` | macOS Apple Silicon (CI = unsigned unless you replace with notarized DMG) |
| `OpenPodcast_*_x64-setup.exe` / `*_en-US.msi` | Windows x64 (SignPath-signed when configured) |

### Windows signing (free via SignPath)

This repo is **public MIT**, which qualifies for [SignPath Open Source](https://about.signpath.io/product/open-source) signing:

1. Apply at SignPath and install the GitHub App on this repo
2. Paste [`.signpath/artifact-configuration.xml`](.signpath/artifact-configuration.xml) into the SignPath project
3. Add secrets/vars listed in [`signing/README.md`](signing/README.md) — including `SIGNPATH_ENABLED=true`
4. Cut the next `v*` tag; CI attaches **macOS + Windows**, with Windows signed when SignPath is connected

Signed Windows builds show publisher **SignPath Foundation**. Until then, releases still ship both platforms (Windows unsigned).

### macOS notarization (local)

```bash
source scripts/sign-env.sh
npm run tauri build
bash scripts/sign-notarize-dmg.sh
```

Upload/replace that DMG on the same GitHub Release.

## License

[MIT](LICENSE)
