# Contributing to Patina IPTV

Thank you for helping. This page covers setup, the checks to run, and the
rules a change has to meet. [AGENTS.md](AGENTS.md) states the project rules in
short form, and [docs/architecture.md](docs/architecture.md) explains how the
code is laid out and why.
The [subsystem ownership and validation map](docs/development.md) locates
the domain owner, adapter and nearest checks for a proposed change.
[Feature recipes](docs/recipes.md) walk through common changes.

## Set up

Run `tools/bootstrap.sh` (Linux and macOS, then `source target/dev-env.sh`) or
`./tools/bootstrap.ps1` (Windows PowerShell) to check prerequisites, sync the
pinned NSH checkout, fetch the guarded `libmpv` runtime and verify a clean
`iptv-app` check. Pass `--install-packages` to `tools/bootstrap.sh` to install
missing OS packages automatically.

Under the hood, a full local check environment needs:

- Rust, the version pinned in `rust-toolchain.toml` (rustup installs it
  automatically), with the `wasm32-unknown-unknown` target.
- The pinned [NSH checkout and CLI](docs/development.md#nsh-pin).
- The platform libraries listed under
  [Build from source](README.md#build-from-source) in the README
  (`tools/ci/linux-packages.txt` on Debian/Ubuntu).
- `cargo-deny` 0.20.2 for the dependency audit in `tools/check.sh` and
  desktop packaging: `cargo install cargo-deny --version 0.20.2 --locked`.
- `cargo-about` 0.9.3 for local desktop packaging (`tools/package-macos.sh`,
  `tools/ci/package-linux.sh`):
  `cargo install cargo-about --version 0.9.3 --features cli --locked`.
- `python3` (3.11 or newer) and `ffmpeg` for the scripts and the synthetic
  test streams.
- On Linux, Xvfb and a Mesa software OpenGL driver for the native player
  scenario.
- For the SQLite store's browser build and its tests: a `clang` with the
  `wasm32` target (it compiles SQLite) and Node.js (it runs the tests,
  `tools/wasm-test.mjs`).

Run the app against the synthetic fixtures as the README's
[Try it with synthetic data](README.md#try-it-with-synthetic-data) shows.

## Check before you send a change

Run the quick checks from the repository root before opening a pull request
and again before marking it ready:

```sh
python3 tools/ci/check-plan.py format
cargo clippy --locked --workspace --all-targets --features iptv-runtime/test-support,iptv-app/test-support -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps
cargo test --locked -p iptv-core -p iptv-presentation
cargo check --locked -p iptv-core -p iptv-presentation --target wasm32-unknown-unknown
python3 tools/ci/check-plan.py architecture
```

After editing app sources or app tests, rerun the architecture command.
It checks [runtime shell boundaries, app architecture and the catalog](docs/architecture.md#verification-before-review),
including test-support code. On Windows, use `python` in place of `python3`
and put the bootstrapped `target/mpv` directory on `PATH`. See
[AGENTS.md](AGENTS.md#pull-requests--verification) for additional checks
when changing the hosts, dependencies, tooling or CI.

The full `tools/check.sh` plan runs the NSH commit check, formatting, line-length and script lints,
Clippy with warnings as errors, `cargo deny`, the tests of every workspace
crate (the app's unit and headless scenario tests included), the app build,
and the unit tests of the build and release scripts. On Linux it also builds
and lints for `wasm32-unknown-unknown`, builds the documentation and runs the
GTK native player scenario on a private Xvfb display. CI runs `tools/check.sh`
on Linux and runs the same plan (`tools/ci/check-plan.py run --host macos`) on
macOS, and `tools/build-windows.ps1 -Check` runs the same crate set on Windows.

One scenario: `cargo test -p iptv-app --features test-support <name>`.

Two extra checks are worth running when they apply:

- `tools/ci/check-android.sh` type-checks the app for Android (needs the NDK
  and `rustup target add aarch64-linux-android`). CI runs it for every pull
  request that changes Rust sources.
- `tools/ci/coverage.sh` measures the library crates and headless application
  scenarios together on Linux, plus an actual GTK player scenario on a private
  Xvfb display. It needs Xvfb, a Mesa software OpenGL driver and `ffmpeg`.
  It writes the summary, LCOV data and HTML under `target/coverage/`.
  `tools/ci/check-coverage-floors.py` enforces each crate's floor; raise a floor
  only after measuring the same lane. The floors are calibrated on Linux CI;
  explicit `-p CRATE` measurements can be run on other hosts without enforcing
  them. Line coverage is not evidence of user journeys, screen-reader
  usability, provider compatibility or behavior on real devices.

### When a device run is needed

A change to the Android host (`hosts/android`), to the video layer
(`crates/iptv-app/src/playback/video.rs`, `player.rs`, the `tv.player` contract), to
input handling on Android, or to threading and storage that Android exercises
differently needs a run on a real device before it merges. Use an Android tablet,
an Android TV device, or both when the change affects both form factors. Run the
changed journey manually with a synthetic test profile and record the devices and
results in the pull request. See [physical-device acceptance](docs/testing.md#physical-device-acceptance).
CI smoke runs on disposable tablet and TV emulators. To run the same checks
locally, use the [disposable AVD runner](docs/testing.md#running-the-emulator).
If you lack a required device or access to TalkBack, list the pending runs
in the PR. A maintainer will complete them before merge.

## Rules for every change

**Synthetic data only.** Fixtures, tests, documentation, screenshots, logs you
paste and commit messages use generated playlists and guides and the local
mock servers in `tools/`. Never commit a real provider's address, name,
channel list, logo or credentials. If you test against a real provider, read
its credentials at run time from outside the repository and leave no trace in
files, logs or screenshots. This applies to issues and pull request
descriptions too.

**Behavior, not artwork.** Patina follows the behavior of a reference TV
guide experience, but shares none of its code, artwork, icons, fonts, layouts
or wording. Do not copy any of those. The palette in
`crates/iptv-app/src/theme.rs` is Patina's own.

**Domain and presentation stay portable.** `iptv-core`,
`iptv-presentation` and the other portable crates must
not depend on NSH or platform APIs, must not block, and must build for
`wasm32-unknown-unknown`. Put I/O behind a port and implement it in an
adapter crate.

**State ownership.** The runtime owns content and operations. Feature
holders in `iptv-presentation` track focus by content identity. Views
render state and send actions.

**One persistent player surface.** Modes change its layout only. Never hide,
detach or re-parent the player view.

**Keep NSH patches small**, with tests. They go upstream later. Developing the
framework locally? Set `IPTV_ALLOW_NSH_DRIFT=1`, and update `nsh.rev` in the same
pull request that needs the new commit.

**Pin what CI downloads.** A third-party GitHub Action is pinned to a full
commit SHA with a version comment; a tool is installed at an exact version
with `--locked`; a download is checked against a SHA-256.

## Commits and pull requests

Open pull requests as drafts while pushing fixups (`gh pr create --draft`).
Once the change is complete, mark it ready (`gh pr ready`) to start the
complete validation run. The draft gate reports an expected deferral while the
PR is a draft. The summary names any lanes waiting for ready-for-review.
Check the individual jobs for failures that need a fix.
[CI tiers](docs/ci.md) describes the scheduling and required checks.

- Write the subject as one imperative sentence that says what the commit
  does, without a type prefix and without a trailing period: "Keep translated
  labels reactive", not "fix: labels".
- Use the body to say what changed and why, including what you ruled out. A
  reviewer should not need the diff to understand the intent.
- One logical change per commit. Keep moves and refactors apart from
  behavior changes.
- Add or update tests with the change. A bug fix comes with a test that fails
  without it.
- Do not edit [CHANGELOG.md](CHANGELOG.md): it is written when a release is
  prepared ([Release notes](docs/release.md#release-notes)), and CI fails a
  PR that changes it. When a user would notice the change, write one
  plain-language sentence in the PR's **Release note** section; otherwise
  write `none`.
- Dependency changes update `Cargo.lock` on purpose, and the runner lock with
  it; see [Locked package builds](docs/release.md#locked-package-builds).

By contributing you agree that your contribution is licensed under
[AGPL-3.0-only](LICENSE), the license of the project.

## Reporting security problems

Do not open a public issue. See [SECURITY.md](SECURITY.md).

## Screen readers and large text

For changes to controls, focus, notices or typography, run this checklist on
both `tab36` and `tv36`, using generated playlists and EPG only. Record the
emulator profile, APK commit, Android font scale, TalkBack version, observed
results and screenshot paths in the PR. An unchecked item is pending, not a
pass. Restore the device's accessibility settings afterwards.

- Enable TalkBack in Android Accessibility settings. Navigate with touch on
  the tablet and D-pad on the TV. Confirm each actionable control has a
  meaningful name and role; decorative images must not become extra stops.
- Open the guide, channel/group lists, settings and choice editors. Confirm
  the currently selected item is announced, toggles announce checked state,
  and state changes are heard without leaving and revisiting the control.
- Trigger a synthetic import failure and an ordinary settings notice. Verify
  the notice is spoken once and focus stays at the initiating control.
- Open and close a chooser and a modal; verify focus returns to the same
  content item, including after a list reorder.
- The frame-rate confirmation prompt on Android TV. `tv36` has one display mode and
  never switches, so run this on a physical Android TV with several modes.
  Turn on Settings → Advanced → Match the content's frame rate. With the
  TV's own Match content frame rate setting at Never, confirm the row's
  second line is spoken, then set it back to its previous value. Then, on
  a synthetic live channel whose rate
  differs from the TV's: the notice before the switch is spoken once and
  leaves focus where it was, and Back during it cancels. The "Keep this
  picture mode?" prompt announces its title, its countdown and the focused
  Revert button. Keep needs a move and OK, and Back reverts.
- Set Patina's Appearance → Font size to Extra large. Also try Android's
  largest system font size and record whether it affects the app. Verify
  settings, backup/restore, organization, custom groups and guide assignment
  remain operable, labels do not overlap, and long guide titles ellipsize while
  retaining the full accessible text.
- For each of `zh`, `zh-Hant`, `ja` and `ko`, select the interface language,
  open the guide and settings, and save a screenshot using synthetic CJK
  channel and program names. Check for missing-glyph boxes and clipping.
- Return the interface language and Android font/accessibility settings to
  their initial values. Include any unresolved failures in the PR.

`tools/ci/android-cjk-screenshots.py emulator-5554 --out target/cjk-tab36`
captures the four CJK startup/guide scenarios from a debug APK built with the
synthetic development playlist. Start the mock server first as described in
`tools/ci/android-smoke.sh`. The script clears app data on its dedicated
emulator. Repeat on `tv36`; inspect every capture for missing glyphs and
clipping, then use the checklist above for settings and TalkBack.
