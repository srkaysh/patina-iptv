# Patina IPTV

<img src="art/icon/banner.svg" width="100%" alt="Patina — the patina wordmark on a vintage TV set with rabbit-ear antennas">

**Keep watching. Find what’s next.**

Browse the guide over live TV, keep your favorites close, and make your
own IPTV playlists feel at home. Pick up a remote, tap the screen, or
reach for your mouse and keyboard.

For Android TV, Android phones and tablets, Linux, macOS, Windows (experimental) and
iPad, and Live TV on Samsung Tizen TVs (experimental, see
[hosts/tizen](hosts/tizen/README.md)). Built in Rust with
[Native Shell (NSH)](https://github.com/longbridge/nsh).

Inspired by TiviMate’s TV guide experience, Patina is an independent
project with its own design, code and artwork, and no affiliation with
TiviMate.

![The TV guide on Linux: the playing channel in the preview, its program description beside it, and the channel rows on a timeline below](docs/screenshots/guide.webp)

<p align="center"><sub>The TV guide, with the playing channel in the preview</sub></p>

![Full-screen playback with the play bar: sound and picture on the left, playback in the middle, the program and the ways to watch on the right](docs/screenshots/play-bar.webp)

<p align="center"><sub>Full screen with the <a href="#the-play-bar">play bar</a></sub></p>

![The channel list over full-screen video, with program information under each entry](docs/screenshots/channel-list.webp)

<p align="center"><sub>The channel list over the video</sub></p>

<sub>Captured on Linux with a curated M3U playlist of public-domain videos
and a local XMLTV guide.
The player shows <a href="https://oceanexplorer.noaa.gov/expedition-feature/okeanos-ex1903-logs-june28/">Ghostly Octopus</a>,
courtesy of the NOAA Office of Ocean Exploration and Research, 2016 Hohonu
Moana. Channel thumbnails come from NOAA Ocean Exploration
(<a href="https://oceanexplorer.noaa.gov/expedition-feature/ex2503-yorktown-mission/">2025 Beyond the Blue</a>
for the Yorktown image),
<a href="https://svs.gsfc.nasa.gov/30771/">NASA</a> and the
<a href="https://www.usgs.gov/observatories/hvo">USGS Hawaiian Volcano Observatory</a>.</sub>

Patina provides no channels or content. You add the playlist or account
your IPTV provider gave you.

On Android TV and Fire TV, install it with the Downloader code **8871993**
([steps](#android-tv-and-fire-tv-with-downloader)).

### Why "Patina"

A patina is the finish that metal earns with age and handling, like the
green of weathered copper. Rust is iron's patina, and Patina is written in
Rust. The name also fits the app's look (dark ink surfaces with mineral
accents, and the vintage TV of its icon) and the way it is meant to be used:
a player that settles into a household's habits through its favorites,
custom groups and history.

## Features

- **Sources:** M3U playlists (by URL or file, including `.m3u.xz`, with HLS,
  MPEG-TS and clear MPEG-DASH `.mpd` channels), Xtream Codes, Stalker portals
  (including optional box serial number) and Emby servers, with several
  playlists browsable together, plus [import from TiviMate](#import-from-tivimate)
  `.tmb` backups.
- **Guide:** XMLTV EPG (plain, gzip or xz) with automatic channel matching,
  per-channel guide choice, customizable current-time line, option to open on
  Favorites or All channels, and catch-up playback where the provider offers it.
- **Sports (alpha):** opt-in **Sports Hub** (**Settings → Sports → Sports Hub**, off
  by default) covering NFL, NBA, college football and Premier League. Loads
  ESPN schedules and team logos, matches games to channels in your guide with
  preferred/fallback channel and group mappings, hides scores by default for
  spoiler-free watching, and offers a **Live games** strip in the play bar,
  kickoff reminders, and favorite or hidden teams and leagues.
- **Watching:** guide over live video, channel list beside the video,
  multiview (up to four tiles on desktop, two on Android TV, Android tablets,
  Android phones in landscape and iPad), picture in picture on the desktops,
  Android phones and tablets and iPad, several player windows on the desktops,
  frame-rate matching on Android and desktop, subtitles, North American closed
  captions (CEA-608/708), audio/video track and picture-size choice, a
  customizable play bar and remappable remote/keyboard controls.
- **Casting:** send the channel to a Chromecast or Google TV from Android
  phones and tablets, Linux, macOS and Windows, and to AirPlay receivers from
  all of them and the iPad, using direct provider playback or a private local
  relay. **Play here** brings the channel back to your device.
- **Library:** favorites, custom groups, reordering, renaming, hiding, history
  and channel/program search.
- **Device sharing:** copy playlists, favorites, custom groups and watch
  history to another device with no account (**Settings → Playlists → Share
  with another device**) over a peer-to-peer connection using a QR code,
  one-time code or nearby discovery, with optional guide settings and VPN
  profile transfer during TV setup.
- **Movies and series:** browse Xtream Codes, Stalker and Emby catalogs by
  playlist and category, search and sort titles, watch trailers where
  provided, choose seasons and episodes, browse cross-playlist **Continue
  watching** and **Recently added** shelves, resume unfinished items (synced
  with Emby) and continue to the next episode.
- **Parental controls:** protect channels, groups, movies and series with a PIN,
  timed or session unlocks, protected settings and a one-time recovery code.
- **Recording:** record the live channel you are watching, from the play bar
  or the guide, and keep the capture running independently of the player
  window. Patina does not schedule future or repeating recordings. Retained
  recordings support pause, seeking, resume and playback from the beginning.
  MPEG-TS and unencrypted MPEG-TS HLS use private local storage outside backups;
  [background execution depends on the host](#recordings-on-tv-tablet-and-desktop).
- **Resilient live playback:** streams that the provider cuts, stalls or skips
  HLS segments on reconnect without dropping to an error screen.
- **App-only VPN (pre-alpha, opt-in):** on Android, Linux, macOS and Windows builds, off by default, route Patina's own traffic
  through a WireGuard, Shadowsocks, SOCKS5/HTTP CONNECT over TLS, VLESS, VMess
  or Hysteria 2 profile (**Settings → General → Network → VPN profile**) from a
  `.conf` file or HTTPS subscription (Clash/Mihomo, v2rayN, sing-box); see
  [app-only VPN setup](docs/plans/2026-12-13-app-vpn.md).
- **Interface languages:** 11 language options with system-language detection
  and a live language picker; [coverage and translation guide](docs/localization.md).
- **Private by default:** on desktop, iPad and Android the local catalog,
  including credentials, is encrypted with SQLCipher (browser TVs have no
  keystore; see [security](docs/security.md#samsung-tizen-host)); HTTPS is
  the default transport. Desktop and Android support whole-app backup and
  restore with a `.ptn` file (legacy `.patinabackup` files still restore). Backups keep the TV guide's setup and
  the app downloads the guide programs again after a restore.
- **Updates:** in-app update checks with **Stable** and **Beta** update
  channels (**Settings → General → Update channel**).

### Import from TiviMate

On desktop or Android, choose **Restore a backup** during setup or in
Settings → General. Select your own TiviMate 5.3.3 `.tmb` file and review
the playlist counts before choosing **Add**. Patina reads the backup locally,
then contacts the providers to refresh newly added playlists. Keep the file
private because it contains reusable logins.

Patina adds enabled Xtream and HTTP(S) M3U playlists. Favorites and hidden
provider groups carry over when their identifiers match the refreshed catalog.
Existing playlists are left alone. Local files, custom groups, history,
parental locks and app preferences do not transfer. Set up parental controls
in Patina separately.

## The play bar

Move the mouse over full-screen video, or tap it, and the play bar appears
along the bottom. It hides after three seconds without use, but stays while
the pointer rests on it or a menu it opened is open. A TV remote reaches the
same controls with OK or Menu.

![The play bar's buttons, numbered from left to right](docs/screenshots/play-bar-controls.webp)

The top line names the channel and program, marks **LIVE**, shows the
picture's resolution and frame rate, and shows the next program when the
guide lists one. The buttons group sound, picture and browsing at the left
edge, playback in the middle, and program information and viewing options at
the right edge.

| # | Button | What it does |
| --- | --- | --- |
| 1 | **Mute** and volume | Click the speaker to mute; drag the slider to set the volume (computers only). |
| 2 | **Display** | The picture size: Normal, Zoom, Zoom wide films, Stretch to fill, Smaller, 4:3, 16:9 or 2.35:1, for this channel or every channel. |
| 3 | **Subtitles and tracks** | Choose the subtitles, then the audio language or video quality when the stream offers a choice. Always shown while a stream plays; it says when there are no subtitles. |
| 4 | **Channel list** | The channels of the playing group over the video. Pick one without leaving full screen. |
| 5 | **TV guide** | Back to the guide. The channel keeps playing in the preview. |
| 6, 8 | **Previous** and **Next channel** | Ch− and Ch+ through the list on screen. |
| 7 | **Play or pause** | Pause and resume. |
| 9 | **Favorite** | Add the channel to Favorites, or remove it. The star fills in for a favorite. |
| 10 | **Program details** | The program's description, times and what follows. |
| 11 | **Record** | Record the program on air. The button turns red; press it again to stop. |
| 12 | **Multiview** | Watch several channels at once. |
| 13 | **New window** | Another Patina window, on its own guide (Linux, macOS, Windows). |
| 14 | **Picture in picture** | Keep watching in a small window while you do something else. |
| 15 | **Cast to TV** | Play the channel on a Chromecast, Google TV or AirPlay receiver. |
| 16 | **Full screen** | The window fills the screen, and back. |

Some buttons appear only when they apply:

- **Rewind**, **Fast-forward** and a timeline join the playback buttons for a
  replay, a recording, a movie or an episode.
- **AirPlay** opens the system's AirPlay menu on macOS (beside **Cast to TV**)
  and on the iPad (in its place).
- **Listen to this** in multiview chooses which screen you hear.
- **Live games** follows **TV guide** while a game plays (Sports). It opens a
  strip of the Sports Hub and the other live games your channels show, your
  teams first, then the recently watched channels. A channel name shows its
  score only when **Show scores** is on and no replay is playing. The top
  line then names the matchup, with **LIVE**, or a grey **NOT VERIFIED** when
  nothing confirms that the channel shows the game.
- **Search** can be added to the play bar in **Settings → Playback → Play bar**
  (where **Display**, **Record** and **Multiview** can also be hidden).
- **More** holds the buttons a narrow window has no room for. A wider window
  shows them all.

Each device shows only what it can do: the volume slider, **New window** and
**Full screen** are on computers only, and a TV leaves out picture in picture.

## Controls

Patina works the same way whichever input you use: choose a channel once to
preview it, and choose it again to watch it full screen. Every shortcut has a
visible way to do the same thing, and **Back** always returns to where you
were. Mod is Ctrl on Linux and Windows and Cmd on macOS. A remote's D-pad
works the same as the arrow keys.

### In the guide

| What | Keyboard | Mouse | Touch | Remote (D-pad) |
| --- | --- | --- | --- | --- |
| Move between channels | ↑ ↓ | Scroll the wheel | Drag up or down | ↑ ↓ |
| Move through time | ← →; Shift+← → an hour, Mod+← → a day; Home for now | Shift+wheel or swipe sideways | Drag sideways | ← → |
| A page of channels | `=` `-`, Page Up and Page Down | — | — | Ch+ Ch− |
| The groups column | Tab (Shift+Tab to leave) | Click a group | Tap a group | ← past the first program |
| Preview a channel; again to watch it full screen | Enter | Click | Tap | OK |
| Menu of a channel, program or group | M or Shift+F10 | Right-click | Long press | Menu, or hold OK |
| Search | `/` or Mod+F | Search in the side menu | Search in the side menu | Search key |

### While watching

| What | Keyboard | Mouse | Touch | Remote (D-pad) |
| --- | --- | --- | --- | --- |
| Show the controls | Enter or M | Move the mouse | Tap the video | OK or Menu |
| Play or pause | Space | ⏯ in the play bar | ⏯ in the play bar | Play/Pause |
| Next or previous channel | ↑ ↓, or `=` `-` | ⏭ ⏮ in the play bar | Swipe up or down, or ⏭ ⏮ | ↑ ↓ or Ch+ Ch− |
| The channel you watched before | P | — | — | → (hold, or hold OK on TV, for recently watched) |
| A channel by number | 0–9 | — | — | Number keys |
| Channel list | ← | Channel list button | Channel list button | ← (hold to show it beside the video) |
| Program information | I | Program details button | Program details button | Info |
| The guide | G (O shows it over the video) | TV guide button | TV guide button | Guide |
| Other live games, while a game plays (Sports) | Live games in the play bar | Live games button | Live games button | OK, then Live games |
| Rewind or fast-forward a replay or video on demand | `[` `]` | Click the timeline | Tap the timeline | ← → or ⏪ ⏩ |
| Back to live from a replay | N | — | — | ⏭ |
| Volume and mute | Mod+↑ ↓, Ctrl+M | Volume slider, speaker | The device's volume buttons; the speaker mutes | The TV's volume |
| Full screen | F11 (Ctrl+Cmd+F on macOS); F fills Patina's window | Double-click the video, or the Full screen button | — | — |
| New window | Mod+N | New window button | — | — |
| Record | — | Record button | Under More on Android phones and tablets | Record |
| Favorite | — | ☆ in the play bar | ☆ in the play bar | Red |
| Back; stop | Escape or Backspace | ‹ at the top left | Back gesture, or ‹ | Back (hold to stop) |

On a remote, hold a key for its second action. Settings → **Remote control**
(**Keyboard** on a computer) lets you change the keys. The
[interaction guide](docs/interaction.md) covers every surface in detail,
including the [desktop keyboard](docs/interaction.md#desktop-keyboard) and
[touch gestures](docs/interaction.md#touch-gestures-in-the-guide).

## Install

### Android TV and Fire TV with Downloader

Typing a long link with a remote is the hard part, so Downloader has a short code.

1. Install **Downloader** from your TV's app store.
2. Open it and enter the code **8871993**. It downloads the latest stable
   release's `Patina-android.apk` from
   `https://github.com/teng-lin/patina-iptv/releases/latest/download/Patina-android.apk`.
3. When the TV asks, allow installs from Downloader, then install Patina.

The code installs the latest stable release. For betas, switch to the Beta
channel in **Settings → General → Update channel** after installing.

### Other platforms

Release builds are published on
[GitHub Releases](https://github.com/teng-lin/patina-iptv/releases):

| Platform | Package |
| --- | --- |
| Android TV, phones and tablets (Android 8.0+) | `.apk` |
| Linux x86_64 (glibc 2.39+, GTK 4.14+) | `.deb`, `.rpm`, `.pkg.tar.zst`, `.AppImage` |
| macOS 14+ (Apple silicon) | `.dmg` (preview: ad hoc signed, not notarized) |
| Windows x64 (experimental) | `-setup.exe` installer (preview: unsigned) |
| iPad | Not released yet; [build from source](#ipad) |

The native Linux packages need the system's GTK 4 and GStreamer; they carry
Patina's guarded libmpv in a private directory.
The AppImage bundles them: GTK and GStreamer from Ubuntu 24.04, and Patina's
own libmpv, built with an LGPL-only FFmpeg from pinned sources. The macOS
disk image and the Windows installer bundle the same build of libmpv.

Release artifacts carry `SHA256SUMS`. With the
[GitHub CLI](https://cli.github.com/) you can check that a download was built
by this repository's release workflow:

```sh
gh attestation verify Patina-<version>-linux-x86_64.AppImage --repo teng-lin/patina-iptv
```

[The release guide](docs/release.md#checksums-provenance-and-sbom) has the
stricter form, checksum verification and the SBOM. Releases up to v0.1.1
predate build provenance. v0.1.4, including the separate `macos-v0.1.4`
download, is also an exception: this command cannot establish its build origin.

### Opening the macOS and Windows builds

The macOS and Windows packages are **previews** until platform signing is
configured: they are not signed with an Apple Developer ID or a Windows
code-signing certificate, and the macOS image is not notarized, so the
system warns before the first launch. Each release's notes say whether its
packages are signed. Check hashes and, where available, build provenance first.

- **macOS (Gatekeeper):** drag Patina to Applications and open it once; macOS
  refuses. Then open System Settings, Privacy & Security, scroll to the
  message about Patina and choose **Open Anyway**. Alternatively remove the
  download marker in a terminal:
  `xattr -dr com.apple.quarantine /Applications/Patina.app`.
- **Windows (SmartScreen):** when "Windows protected your PC" appears, choose
  **More info**, then **Run anyway**.

## Trust and security

- Patina is a player: it provides no channels or content. It has no Patina
  account, no advertising or analytics SDKs, and sends no automatic diagnostics
  or viewing history to the project
  ([privacy policy](https://teng-lin.github.io/patina-iptv/privacy-policy/)).
- It is open source under [AGPL-3.0](LICENSE). Release files are built by this
  repository's release workflow, each with a build provenance attestation that
  `gh attestation verify` checks (see above). Releases up to v0.1.1 and v0.1.4 are
  [historical exceptions](docs/release.md#checksums-provenance-and-sbom).
- Every release has `SHA256SUMS` and software bills of materials (the
  `*.cdx.json` files) for the app and its media runtimes.
- In-app updates are checked against a signed manifest (`update.json` and
  `update.json.minisig`); see
  [Signed update manifest](docs/release.md#signed-update-manifest).
- Playlist logins stay on your device, in a catalog encrypted with SQLCipher
  on desktop, iPad and Android, and go only to the provider you configured.
  [The security model](docs/security.md) lists the exceptions, such as the
  Linux file key and browser TVs.
- The macOS and Windows builds are still previews: not signed with an Apple
  Developer ID or a Windows certificate, and not notarized, so the system warns
  you ([how to open them](#opening-the-macos-and-windows-builds)).
- Full verification steps:
  [Checksums, provenance and SBOM](docs/release.md#checksums-provenance-and-sbom).

## Build from source

### Setup

On Linux and macOS, run the idempotent bootstrap script from the repository
root (or any git worktree):

```sh
tools/bootstrap.sh               # add --install-packages to install missing OS packages
source target/dev-env.sh         # load the pinned guarded libmpv library paths
```

Pass `--check-only` to inspect prerequisites without modifying anything, or
`--direnv` to also write `.envrc`.

If you installed Rustup through Homebrew, add its keg to the `PATH` in shells
where you build Patina:

```sh
export PATH="$(brew --prefix rustup)/bin:$PATH"
```

On Windows (PowerShell):

```powershell
./tools/bootstrap.ps1
```

### What bootstrap does

- **Rust:** checks or installs the release pinned in `rust-toolchain.toml` with
  `clippy`, `rustfmt` and the `wasm32-unknown-unknown` target (for Android add
  `aarch64-linux-android`, `armv7-linux-androideabi` and `x86_64-linux-android`).
- **NSH:** clones or updates the sibling [NSH checkout](docs/development.md#nsh-pin) at
  `../nsh-patina` to `nsh.rev` and builds `nsh-cli` (`--skip-nsh` skips this).
- **Linux host packages:** checks (or installs with `--install-packages`) the
  same package list as CI (`tools/ci/linux-packages.txt`, plus `dnf` and
  `pacman` equivalents on Fedora and Arch):
  <!-- linux-packages:start -->
  `clang`, `cmake`, `dbus-daemon`, `ffmpeg`, `libdbus-1-dev`,
  `libgstreamer-plugins-base1.0-dev`, `libgstreamer1.0-dev`, `libgtk-4-dev`,
  `libmpv-dev`, `libpipewire-0.3-0t64`, `libssl-dev`, `libva-drm2`,
  `ninja-build` and `pkg-config`.
  <!-- linux-packages:end -->
- **macOS:** checks Xcode Command Line Tools and Homebrew `python` (3.11+),
  `pkgconf` and `ffmpeg`. It checks Homebrew's keg-only Rustup path when either
  `rustup` or `cargo` is missing from `PATH`. The prebuilt guarded `libmpv`
  runtime targets Apple silicon (`arm64`).
- **Bundled fonts:** verifies `crates/iptv-app/fonts` and runs
  `tools/fetch-fonts.sh` only if the font files are absent.
- `python3` (3.11+) and `ffmpeg` for the build helpers and synthetic test streams.

Mobile targets have separate toolchain prerequisites outside `bootstrap.sh`:

- **Android:** JDK 21, SDK platforms `android-35` (NSH packaging) and
  `android-36` (Gradle host), build-tools `35.0.1` and NDK `30.0.16248370`.
- **iPad:** Xcode. `tools/fetch-mpvkit.sh` downloads the libmpv build.

Linux and macOS development builds also require Patina's native relay guard.
`tools/bootstrap.sh` fetches and SHA-256-verifies the pinned runtime into
`target/mpv-runtime-<platform>` and writes `target/dev-env.sh` (`--skip-runtime`
skips this). To perform that step manually (use `platform=macos` on macOS):

```sh
platform=linux
archive=$(python3 tools/ci/native_candidates.py "$platform")
python3 tools/mpv-runtime-unix/runtime.py fetch --platform "$platform" --archive "$archive" --destination "target/mpv-runtime-$platform"
export LIBRARY_PATH="$PWD/target/mpv-runtime-$platform/lib"
export LD_LIBRARY_PATH="$LIBRARY_PATH"
export IPTV_RS_MPV_LIB_DIR="$LIBRARY_PATH"
export DYLD_LIBRARY_PATH="$LIBRARY_PATH"
```

Published assets are verified by SHA-256. During an unmerged runtime update,
`gh` with read access to the repository's Actions artifacts fetches the exact
checksum-pinned candidate instead. HTTP playback fails closed when the native
guard is absent. Windows and iPad build scripts fetch the guarded runtime.

### Windows (x64, experimental)

Windows uses NSH's Win32/Direct2D backend. Install Visual Studio
2022 Build Tools with **Desktop development with C++** and a Windows SDK,
Rust's MSVC toolchain, and Strawberry Perl on `PATH` (for bundled OpenSSL).
The Windows build requires the pinned NSH checkout above. You can skip building
the NSH CLI.

From PowerShell:

```powershell
./tools/build-windows.ps1 -Check -Run
# Optimized executable and libmpv DLL in target/release:
./tools/build-windows.ps1 -Release
```

The script downloads Patina's checksum-pinned x64 libmpv runtime and copies
`libmpv-2.dll` beside `iptv-app.exe`. Keep these two files together when
running the app. `-Check` runs the full Windows suite ([validation
tiers](docs/ci.md)) and also needs Python to compare the NSH checkout with
`nsh.rev`. A first build compiles OpenSSL from source and can take several
minutes. For direct Cargo commands, put Strawberry Perl's `perl/bin` and
`c/bin` directories, plus `target/mpv`, on `PATH`.

The per-user installer adds a Start menu shortcut, bundles libmpv and the VC
runtime, and preserves settings and playlists on uninstall. It is currently
unsigned, and no portable app ZIP is produced. See
[the release guide](docs/release.md#windows-installer-experimental) for how it
is built, the [runtime build](tools/mpv-runtime/README.md) and source
retention.

Settings and encrypted data live in `%LOCALAPPDATA%\Patina`; the database
key lives in Windows Credential Manager. The existing desktop keyboard,
fullscreen, multiview and picture-in-picture paths are enabled. PiP shares
the original player. Video is composed below the UI with ANGLE (OpenGL ES on
Direct3D 11) into shared Direct2D surfaces, with automatic fallback to mpv's
software renderer when GPU rendering is unavailable.

To build the installer locally (requires Python and `cargo-about` 0.9.3):

```powershell
cargo install cargo-about --version 0.9.3 --features cli --locked
./tools/package-windows.ps1
./tools/ci/check-windows-package.ps1
```

The packaging script installs a checksum-pinned Inno Setup compiler under
`target/tools`. The smoke check uses a fresh synthetic profile and refuses to
replace an existing installed copy.

### Run

```sh
cargo run -p iptv-app            # Linux or macOS desktop
```

Android:

```sh
tools/sync-host.sh               # builds libnsh.so into the Android host
(cd hosts/android && ./gradlew assembleDebug)
adb install -r hosts/android/app/build/outputs/apk/debug/app-debug.apk
```

#### iPad

The iPad app runs on devices but is not yet distributed. It plays video
through the same libmpv player as the desktops (MPVKit's LGPL build) and adds
touch navigation of its own. For the simulator, follow
[iOS simulator validation](docs/testing.md#build-install-and-launch).

Installing on a device needs Developer Mode on the iPad and a development
profile for `com.hantekllc.iptvrs`. Set `signing_identity` to the signing
identity's SHA-1, `provisioning_profile` to the profile's absolute path and
`device_id` to the iPad's identifier:

```bash
rustup target add aarch64-apple-ios
tools/fetch-mpvkit.sh            # libmpv xcframeworks, checksums pinned
export IPTV_RS_MPVKIT="$PWD/target/mpvkit"
source tools/ci/locked-build-env.sh
nsh="$PWD/../nsh-patina/target/release/nsh"
(cd crates/iptv-app && "$nsh" package . --target ios --icon icon-ios.png \
  -o ../../target/ios --sign "${signing_identity:?}" --profile "${provisioning_profile:?}")
xcrun devicectl device install app --device "${device_id:?}" target/ios/Patina.app
```

Desktop packages: `tools/ci/package-linux.sh` and `tools/package-macos.sh`.

#### macOS package (`Patina.app` and `.dmg`)

Building the self-contained macOS bundle also needs `cargo-about` (0.9.3) and
`cargo-deny` (0.20.2):

```sh
cargo install cargo-about --version 0.9.3 --features cli --locked
cargo install cargo-deny --version 0.20.2 --locked
```

Or fetch the pinned upstream binaries directly into `~/.cargo/bin`:

```sh
python3 tools/ci/restore-cargo-tool.py "cargo-about:0.9.3:cli:macOS-ARM64" "$HOME/.cargo/bin/cargo-about"
python3 tools/ci/restore-cargo-tool.py "cargo-deny:0.20.2::macOS-ARM64" "$HOME/.cargo/bin/cargo-deny"
```

Then build the ad hoc signed bundle (this downloads the pinned Sparkle archive
into `target/sparkle/` and bundles `libmpv` and `Sparkle.framework`):

```sh
bash tools/package-macos.sh        # writes target/package/Patina.app
```

To install it into `/Applications` cleanly:

```sh
rm -rf /Applications/Patina.app
ditto target/package/Patina.app /Applications/Patina.app
```

To wrap `target/package/Patina.app` into a `.dmg`, set `VERSION` to the version
in the workspace `Cargo.toml`. For example:

```sh
VERSION=0.2.4-beta.2 bash tools/ci/package-macos.sh
```

### Try it with synthetic data

The repository has no real provider data. Local mock servers stand in:

```sh
python3 -I tools/make-iptv-fixtures.py --host 127.0.0.1:8089
tools/make-hls-fixtures.sh --serve &      # playlist, EPG and HLS on :8089
IPTV_RS_DEV_PLAYLIST=http://127.0.0.1:8089/iptv/playlist.m3u cargo run -p iptv-app
```

Use `10.0.2.2` instead of `127.0.0.1` from an Android emulator. The
fixture channels end; `tools/mock-server.py --loop` serves them as endless
live streams for long runs (see
[fixture streams](docs/testing.md#fixture-streams-ending-or-looping-live)). Other
mocks: `tools/mock-xtream.py` (Xtream API), `tools/mock-live-cuts.py`
(live streams the server keeps cutting), `tools/make-track-fixtures.sh`
(multiple audio and subtitle tracks).

## Movies, series and parental controls

**Movies** and **Shows** in the navigation rail open the on-demand catalog
provided by Xtream Codes, Stalker or Emby sources. Filter by playlist/category, search
by title and choose a sort order. Details show available metadata, seasons and
episodes; Continue watching restores saved progress. Episode playback can
continue into the next season. Availability and metadata depend on the provider.
M3U imports remain channel playlists; Patina does not guess a movie catalog
from channel names or URL extensions.

To connect Emby, select **Emby server** under **Add playlist** and enter the
server address, username and password. Pick a movie or episode in **Movies**
or **Shows** to play or resume it. Patina sends playback progress back to Emby.

**Continue watching** and **Recently added**, below Live TV in the rail, list
movies and series from every enabled playlist in one place; the app still
starts on the guide. They appear whenever any enabled playlist has movies or
series, even while a live-only playlist is shown (Movies and Shows follow the
playlist on screen). Each row names its playlist, so titles that two
playlists share stay separate. Choosing a row opens the same details as Movies
and Shows: play, resume, seasons and episodes, on the same player. Leaving
and reopening a shelf returns to the same title, found by identity wherever
it now is, however deep: the shelf shows the page of 40 holding it. **Load
more** continues below and **Load previous** (or Up on the first title with a
remote) above, a page at a time. If the title has left the shelf, it opens at
the top; if the lookup fails, an error and **Retry** keep the title to find.

- *Continue watching* holds movies started for at least five seconds and not
  finished, the most recently watched first. A series appears once and
  follows the episode watched last. It stays while you are watching it, even
  if the next episode was stopped within five seconds, but a series only
  glanced at does not appear. When the episode watched last was finished, the
  row offers the next episode from its start. Finishing the final episode
  removes the series, and an older half-watched episode does not bring it
  back; playing one of its episodes again does.
- *Recently added* sorts by the date the provider reports adding a movie or
  last changing a series, newest first. Titles without such a date follow by
  name. The release year is never used as that date.
- Disabled playlists are left out, and a deleted playlist's progress goes
  with it. Protected titles keep their row but not their poster or plot, and
  open only after the parental PIN. Playing always asks the provider for a
  fresh link.
- When something fails, **Retry** repeats exactly that: the same page (the
  titles already shown stay), the same title's details, or the same episode
  played the same way (resumed or from its start), after reading its details
  and link afresh and checking the parental lock and the playlist again. A
  playlist deleted and added again, or whose provider settings were edited,
  since the title was chosen is not used by Retry: nothing plays, and the
  title has to be chosen again.

Use **Block channel**, **Block group** or the on-demand block control to protect
content. The first protected action sets a four-to-eight-digit PIN and displays
a recovery code. Parental settings control live/on-demand protection, unlock
scope and whether opening general settings requires the PIN. Changing parental
policy, protected organization or backups still requires administrative unlock.
Recovery resets the PIN and rotates the recovery code. Viewing locks do not
cancel recordings that were already authorized.

## Recordings on TV, tablet and desktop

Choose **Record** on the play bar to start recording the playing live channel
immediately; the control turns red while capture is active. Press it again to
stop recording while playback continues.

Record is offered where you stay with the capture until it ends: on Android TV
and the desktops in the play bar, the program details and the Record key; on
Android phones and tablets under the play bar's **More** and in the program
menu. The iPad and the Samsung TV packages do not record. **Recordings** is in
the rail on Android TV and the desktops; on Android phones and tablets and on
the iPad it appears once the library holds a recording. Before a capture starts
Patina checks the 32 GiB library budget, the free space it needs (about 3.6 GB
an hour) and a free provider connection, and says what could stop it; see
[host limits and notices](docs/platform-support.md#record-now-and-the-recordings-library).

On a TV while watching, press Menu or long-press OK to open the control strip,
then choose **Record**.
In the guide, long-press a current program (right-click on desktop) to open
its menu and choose **Record**, without starting or changing playback.
Only a program on now can be recorded: Patina does not schedule future
programs, repeat recordings or wake the device to record.
The navigation rail's **Recordings** entry manages current and finished
recordings. Tap a finished recording to play or resume it. Back returns
to Recordings while playback continues; the playing row or **Return to playback**
returns to the player without reopening the stream. The guide's video preview
also returns to saved playback.

The row's stop control ends a recording and retains captured media; a
recording that has not started yet can be canceled. The trash icon on the right asks for confirmation.
Canceling leaves playback and the file intact. Confirming deletion automatically
stops that file if it is playing, then deletes it; other playback is unaffected.
Remote users can open secondary actions with Menu. A dot marks recording
programs in the guide.

On Android, capture runs in a foreground service with a notification. Android
force stop prevents execution until Patina is opened again, and Android 15 can
limit background capture to six hours in a 24-hour period. Device, network and
storage availability still apply. On desktop, quitting while a recording runs
asks first, then stops the recording and keeps what was recorded; closing the
window is covered in the [interaction contract](docs/interaction.md#closing).

Upgrading from a version that could schedule recordings cancels its pending
jobs and repeating rules, keeps their recordings (an interrupted capture as a
partial one), lists what was canceled in Recordings until you close the notice,
and removes the background launchers and alarms that version registered.

Finished and partial recordings offer resume and playback from the beginning;
the player uses its normal pause, rewind, fast-forward and seek bar controls.
Interrupted recordings retain captured media and recover the remaining time
when possible; gaps are reported. Reminders and network recording
destinations remain outside this feature. Provider accounts need enough
connections for watching plus recording. **Streams at once** (**Settings →
Playlists**) is one value for every playlist: **Automatic** uses each
provider's reported allowance, or two streams when the allowance is unknown,
and a number from 1 to 20 caps every playlist. Known provider limits still
apply. Watching and recording currently use separate upstream connections. Accounts identified
as the same Xtream/portal account share their budget. M3U account associations
are unknown and are counted conservatively against other streams.

Media is stored beside the catalog directory, in its `-recordings` sibling,
with a limit of 8 GiB per recording, four simultaneous recorders and a
conservative 32 GiB media budget. Recordings are not encrypted with the
catalog and are excluded from portable and OS backups. Catalog restore drops
the backup's recording jobs and history (including schedules an earlier
version kept) and keeps this device's recordings, so their media in that
directory stays playable.

## Development

| Path | What |
| --- | --- |
| `crates/iptv-core` | Domain types and rules for guide, playback, recording and user data |
| `crates/iptv-presentation` | Shared feature state, display data and localization |
| `crates/iptv-nav` | Remote keys, long presses, key-to-action map |
| `crates/iptv-settings` | Settings schema, store and backup JSON |
| `crates/iptv-providers` | M3U parser, Xtream, Stalker and Emby clients |
| `crates/iptv-epg` | XMLTV parser and channel matching |
| `crates/iptv-guide` | Guide schedule and stream resolution |
| `crates/iptv-import` | Source and guide import pipeline |
| `crates/iptv-search` | Channel and program search |
| `crates/iptv-library` | Channel organization, custom groups, ordering, favorites and history |
| `crates/iptv-player-mpv` | libmpv playback adapter for desktop and iPad |
| `crates/iptv-cast` | Native Chromecast and AirPlay discovery, pairing and control |
| `crates/iptv-runtime` | Headless application runtime, lanes, background tasks and recorder |
| `crates/iptv-sync` | Sharing a library with another device: model, merge rules, codes, nearby devices and Iroh transport |
| `crates/iptv-net` | HTTP adapter (reqwest + rustls) |
| `crates/iptv-tunnel` | Optional native app VPN engine and DNS transport |
| `crates/iptv-store-sqlite` | SQLite store: encrypted natively, in-memory chunk files in the browser |
| `crates/iptv-sqlcipher-init` | Native SQLCipher initialization barrier |
| `crates/iptv-web` | Browser adapters and Live TV web bridge for Samsung Tizen |
| `crates/iptv-app` | NSH app: screens, theme, video layer (libmpv on desktop and iPad) |
| `crates/iptv-test-headless` | Dev-only headless test wrapper shared by `iptv-app` unit and scenario tests |
| `crates/iptv-tui` | Terminal host for synthetic-playlist inspection |
| `vendor/nsh-tv` | Vendored Android TV raw key-event adapter for NSH |
| `hosts/android` | Kotlin host with the Media3 player |
| `tools/` | Bootstrap, mock servers, fixtures, packaging and CI scripts |

All crates under `crates/` except `iptv-app`, `iptv-cast`, `iptv-net`,
`iptv-store-sqlite`, `iptv-sqlcipher-init`, `iptv-player-mpv`, `iptv-runtime`,
`iptv-tui`, `iptv-tunnel` and `iptv-web` are sans-IO and build for `wasm32-unknown-unknown`.
`iptv-store-sqlite` (through `sqlite-wasm-rs`, without SQLCipher), `iptv-web`,
`iptv-runtime` (without its `native` feature) and `iptv-app` (web host) also
build for `wasm32-unknown-unknown`.

Run every check before committing:

```sh
tools/check.sh
```

The app's scenario tests in `crates/iptv-app/tests/app/` run the whole app
headless, each in its own process with an empty `$HOME`.
`cargo test -p iptv-app --features test-support <name>` runs one.

Useful environment variables: `IPTV_RS_AUDIO=null` (mute),
`IPTV_RS_HWDEC` (mpv `hwdec`), `RUST_LOG=info` (player state, never stream
addresses).

On Android and desktop, turn on **Settings → General → Data and privacy → Playback diagnostics**
to sample active playback every second. The switch takes effect while a stream
is playing and is saved for the next launch. **Send a diagnostic log** includes samples
on devices that offer it.

On desktop, for scripted runs,
`IPTV_RS_PLAYBACK_STATS=1` enables sampling regardless of the switch. Filter the local diagnostic log for
`iptv_player_mpv::playback_stats` to see one JSON record per sample. Each
record includes decoded dimensions, frame rates, decoder, mpv drop counters,
estimated demuxer buffer and input rate, and buffering and pause flags. Missing
values are `null`. Compare successive drop counters during uninterrupted
playback within the same `worker` and `entry`. Start a new comparison after a
seek or video reconfiguration, or if a counter decreases. Input rate is
measured at mpv's demuxer and can drop between batches or while the cache is
full. The counters cover mpv's decoder and video output. The compositor has
its own presentation timing. On Linux, macOS and Windows, look for
`iptv_player_mpv::frame_timing`. Match it to the mpv sample by `player`
and `entry`, then compare the log timestamps. The record summarizes fresh
draws, the longest wait from a pending mpv update to the surface's draw, the
longest draw time on the UI thread and the largest gap between fresh draws. It
also includes the framebuffer size, scale, refresh rate and GPU vendor. When
the system provides presentation timestamps, the record includes the count and
the maximum draw-to-presentation time and inter-presentation gap. Feedback may
arrive after the corresponding draw sample. During a stall, the report shows
how long it has been since the last fresh draw and the age of any pending mpv
update. A null latency means no timing was available. Use steady playback on
the same display as a baseline. A long request-to-draw interval alone does not
establish that a deadline was missed. On Linux, when two surfaces share a
player, the fresh draw belongs to the surface that consumes the mpv update. A
zero-draw report for the other surface can occur during normal playback.
The summaries are periodic, so playback can stop before a partial interval
is written.
Windows adds `renderer` (`angle` on the GPU, or `software`),
`max_request_to_ui_us` (the part of the wait before the UI thread heard of the
update) and `max_gpu_finish_us` (the part of the draw the UI thread spent
waiting for the GPU; null when GPU fences make that wait unnecessary). Its
presentation fields are null.
macOS reports the draw duration before Core Animation flushes the OpenGL
context. Its presentation and refresh-rate fields are null.
`display_max_fps` is the maximum rate the current screen supports.
When the player buffers with an empty cache, check the same timestamps for
provider request failures or a live relay wait for new media. Rising frame
drops while the cache has video are a cue to check decoder load, stream
timestamps, and presentation timing.

On Android, filter `adb -s SERIAL logcat -s nsh:I` for `iptv_app::playback::android_stats`.
Each JSON sample identifies the player surface and playback attempt (`entry`),
and includes video dimensions, the declared frame rate, the active display
mode's refresh rate, effective video playback speed, buffered milliseconds and pause and
buffering flags. Compare Media3's cumulative `dropped_buffers` within the same
`entry` and `decoder_generation`. `dropped_inputs` counts the subset dropped
before decoding. For positive `window_ms`, divide `releases` by the window's
duration in seconds for the rate of video frames submitted to the surface. The record
includes the largest completed interval between releases and the age of the
last release, in microseconds. `codec_rendered` counts Android 14+ codec
callbacks, which can arrive after the release window. Missing values are
`null`. Use the [Android cadence probe](docs/testing.md#frame-cadence-on-android)
for SurfaceFlinger presentation timing.

- [CONTRIBUTING.md](CONTRIBUTING.md): setup, checks and commit style;
  [AGENTS.md](AGENTS.md) has the project rules for contributors and coding
  agents.
- [Documentation map](docs/README.md): the maintained document for each topic,
  including [architecture](docs/architecture.md), the
  [subsystem map](docs/development.md), the
  [runtime API contract](docs/architecture.md#internal-service-contract-v1),
  [feature availability](docs/platform-support.md),
  [accessibility](docs/testing.md#accessibility-journeys), [security](docs/security.md) and
  [releases](docs/release.md).
- [Architecture campaign results](docs/plans/2026-12-15-phase-12-campaign-assessment.md) and
  [test stability guidance](docs/test-stability.md) for contributors.
- [CHANGELOG.md](CHANGELOG.md): changes per release.
- [SECURITY.md](SECURITY.md): how to report a vulnerability.

`python3 tools/bump-version.py patch` bumps the version. A `v<version>`
tag builds and publishes the release.

## License

[AGPL-3.0-only](LICENSE). Bundled Roboto fonts are under the
[SIL Open Font License](crates/iptv-app/fonts/OFL.txt). Packages that
bundle FFmpeg and mpv carry their licenses too, and the
[source of those bundled libraries](docs/release.md#corresponding-source-for-bundled-media-libraries)
is published: the retained source archive of each platform's libmpv build
(named in the package's `SOURCE.txt`), and
`Patina-<version>-linux-native-sources.tar` beside the packages for the
Ubuntu libraries the AppImage bundles.
