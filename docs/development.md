# Changing Patina

Start with [AGENTS.md](../AGENTS.md) for repository-wide rules and
[architecture](architecture.md) for dependency direction. This map locates
the owner and the closest validation for a change; it does not replace the
full checks before finishing or the release gates.
Setup, contribution policy and physical-device validation requirements remain
in [CONTRIBUTING.md](../CONTRIBUTING.md).

Validation scheduling and required-check behavior are documented in [CI tiers](ci.md).

The [documentation map](README.md), [NSH pin](#nsh-pin),
[disposable emulator runbook](testing.md#disposable-android-validation) and
[release recovery procedure](release.md#release-contract-and-recovery) cover
operational handoff. Keep one Cargo target directory per worktree; record both
application and pinned framework SHAs with validation evidence.

## Find the owner

| Change | State/policy and orchestration | Adapter or host | Closest validation |
| --- | --- | --- | --- |
| Provider parsing/import | [providers](../crates/iptv-providers/src/lib.rs), [import](../crates/iptv-import/src/lib.rs), [runtime imports](../crates/iptv-runtime/src/imports.rs) | [network](../crates/iptv-net/src/lib.rs) | `cargo test -p iptv-providers -p iptv-import -p iptv-net`; synthetic mock import and cancellation scenarios |
| Guide and focus | [core](../crates/iptv-core/src/lib.rs), [guide](../crates/iptv-guide/src/lib.rs), [guide focus](../crates/iptv-presentation/src/guide.rs), [navigation](../crates/iptv-nav/src/lib.rs), [runtime guides](../crates/iptv-runtime/src/guides.rs) | [app input](../crates/iptv-app/src/shell/input.rs) | `cargo test -p iptv-core -p iptv-guide -p iptv-nav -p iptv-presentation`; app guide navigation/refresh scenarios |
| XMLTV and guide repair | [EPG parser](../crates/iptv-epg/src/lib.rs), [runtime checks](../crates/iptv-runtime/src/guide_checks.rs), [repair](../crates/iptv-runtime/src/guide_repair.rs) | [network](../crates/iptv-net/src/lib.rs), [store](../crates/iptv-store-sqlite/src/lib.rs) | `cargo test -p iptv-epg`; runtime guide-check/repair scenarios and the selected parser fuzz workflow |
| Library and search | [library](../crates/iptv-library/src/lib.rs), [search](../crates/iptv-search/src/lib.rs), [runtime search](../crates/iptv-runtime/src/search.rs), [VOD](../crates/iptv-runtime/src/vod.rs) | [store](../crates/iptv-store-sqlite/src/lib.rs) | `cargo test -p iptv-library -p iptv-search`; runtime VOD/source-identity tests; [on-demand discovery store queries](../crates/iptv-store-sqlite/src/vod.rs) and [runtime discovery scenarios](../crates/iptv-runtime/tests/it/vod_library.rs) |
| Settings | [schema](../crates/iptv-settings/src/lib.rs), [runtime](../crates/iptv-runtime/src/settings.rs) | [settings view](../crates/iptv-app/src/screens/settings_view.rs) | `cargo test -p iptv-settings`; app settings, persistence and backup/restore scenarios |
| Persistence and migrations | [service ownership](../crates/iptv-runtime/src/store_service/mod.rs) | [SQLite](../crates/iptv-store-sqlite/src/lib.rs), [SQLCipher initialization](../crates/iptv-sqlcipher-init/src/lib.rs) | `cargo test -p iptv-store-sqlite -p iptv-sqlcipher-init`; [historical migration fixtures](../crates/iptv-store-sqlite/tests/it/migrations.rs); the browser build's tests with [`tools/wasm-test.mjs`](../tools/wasm-test.mjs) |
| Parental policy | [portable policy](../crates/iptv-core/src/parental.rs), [runtime admission](../crates/iptv-runtime/src/parental.rs) | [PIN UI](../crates/iptv-app/src/screens/parental_view.rs) | `cargo test -p iptv-core -p iptv-presentation parental`; [runtime parental-access scenarios](../crates/iptv-runtime/tests/it/parental_access.rs) and app parental scenarios; revocation during queued work |
| Recording lifecycle | [portable model](../crates/iptv-core/src/recording.rs), [runtime](../crates/iptv-runtime/src/recordings.rs), [native ownership](../crates/iptv-runtime/src/recordings/host.rs) | [recording host adapter](../crates/iptv-app/src/host/native/recording_host.rs), [Android host](../hosts/android) | [runtime recording recovery](../crates/iptv-runtime/src/recordings/recovery_tests.rs) and app recorder-startup/transport scenarios; device background/resume checks |
| Playback and native controls | [core playback](../crates/iptv-core/src/playback.rs), [runtime playback](../crates/iptv-runtime/src/playback.rs), [opening](../crates/iptv-runtime/src/opening.rs) | [player adapter](../crates/iptv-player-mpv/src/lib.rs), [persistent surface](../crates/iptv-app/src/playback/video.rs), [Android host](../hosts/android) | `cargo test -p iptv-player-mpv`; app playback/PiP/multiview scenarios; native playback on each changed host |
| Samsung Tizen host (Live TV) | [web application](../crates/iptv-web/src/lib.rs), [guide snapshot](../crates/iptv-epg/src/snapshot.rs) | [Tizen host](../hosts/tizen/README.md) | `cargo test -p iptv-web -p iptv-epg`; `hosts/tizen/build.sh`, then launch, list, zap and relaunch on a Tizen 5.5 TV |
| Samsung Tizen NSH host (opt-in) | [web host](../crates/iptv-app/src/host/web.rs), [browser store](../crates/iptv-app/src/host/web/store.rs) | [Tizen NSH host](../hosts/tizen-nsh/README.md) | the wasm32 lints in [the check plan](../tools/ci/check-plan.py); `hosts/tizen-nsh/build.sh --stage`, then a TV run |
| Localization/accessibility | [portable messages](../crates/iptv-presentation/src/i18n.rs), [contrast policy](../crates/iptv-app/src/theme.rs) | [message adapter](../crates/iptv-app/src/kit/i18n.rs), [assistive-technology checklist](../CONTRIBUTING.md#screen-readers-and-large-text) | presentation catalog tests, app catalog/interface-language/accessibility scenarios; actual assistive-technology checks for host changes |
| Release and packaging | [release contract](release.md), [workflow](../.github/workflows/release.yml) | [CI tools](../tools/ci), [Android hosts](../hosts/android) | affected Python/shell/host tests, package smoke and workflow gates from the release contract |

Runtime services have [a declared compatibility boundary](architecture.md#internal-service-contract-v1).
Read it before changing public APIs: other public helpers may be experimental.
Transport, credentials and backups follow the [security contract](security.md).
Messages and language fallbacks follow the [localization contract](localization.md).

## Choose checks

Run targeted checks while iterating. For app scenarios, use
`cargo test -p iptv-app --features test-support --test app FILTER`, replacing
`FILTER` with a module/test name listed by
`cargo test -p iptv-app --features test-support --test app -- --list`.
Runtime test-support scenarios use
`cargo test -p iptv-runtime --features test-support`.
Useful exact commands for the map's domains include:

```sh
cargo test -p iptv-runtime --test it persistence_safety::
cargo test -p iptv-runtime --test it data_startup::
cargo test -p iptv-runtime --test it parental_access::
cargo test -p iptv-runtime --test it vod_library::
cargo test -p iptv-runtime --lib vod::
cargo test -p iptv-runtime --features test-support --lib imports::recovery_tests
cargo test -p iptv-runtime --features test-support --lib recordings::
cargo test -p iptv-runtime --features test-support --test it lifecycle_recovery::
cargo test -p iptv-runtime --features test-support --test it native_backup::
cargo test -p iptv-runtime --features test-support --test it command_journeys::
cargo test -p iptv-runtime --features test-support --test it library_journeys::
cargo test -p iptv-runtime --features test-support --test it guide_journeys::
cargo test -p iptv-runtime --features test-support --test it parental_recovery::
cargo test -p iptv-runtime --features test-support --test it vod_import_pipeline::
cargo test -p iptv-store-sqlite --lib vod::
cargo test -p iptv-store-sqlite --lib -- --ignored --nocapture discovery_latency
cargo test -p iptv-app --features test-support --test app vod_library
cargo test -p iptv-app --features test-support --test app library_management
cargo test -p iptv-app --features test-support --test app cov_settings_screen
cargo test -p iptv-app --features test-support --test app backup_restore
cargo test -p iptv-app --features test-support --test app recorder_startup
cargo test -p iptv-app --features test-support --test app recordings_transport
cargo test -p iptv-app --features test-support --test app tv_player
cargo test -p iptv-app --features test-support --test app pip_control
cargo test -p iptv-app --features test-support --test app multiview_menu
cargo test -p iptv-app --features test-support --test app catalog_lint
cargo test -p iptv-app --features test-support --test app interface_languages
cargo test -p iptv-app --features test-support --test app accessibility_visibility
python3 tools/ci/test-release-workflow.py
python3 tools/ci/test-publish-release.py
python3 tools/ci/test-rehearsal.py
```

Headless scenarios prove model, layout and native-prop behavior, not actual
decoding or screen-reader usability. Runtime scenarios use real temporary
SQLCipher stores at persistence boundaries, with generated network responses,
media, credentials and identifiers. A worker gate signals actual entry, so its
timeout detects a missing acknowledgement rather than establishing readiness,
and dropping a test gate releases its worker during assertion unwinding.
Assert what a failure must not change, not only that the branch ran. Native mpv
tests exercise an actual decoder; emulator smoke is separate from physical
TV or tablet evidence.

Examples of impact assessment:

- A settings-only change needs schema/default/serialization checks and the
  affected settings screen. A persisted setting also needs restart and
  backup/restore coverage; a translated label needs catalog/layout checks.
- A persistence change needs real SQLite migrations from historical fixtures,
  repeated startup and failure preservation. Exercise encrypted opens and
  restore when those paths are touched, rather than using SQL mocks alone.
- A playback change needs player-contract and native host checks, including
  stale source events, pause/seek and surface lifetime. PiP must keep using
  surface 0's player without opening another stream.
- An Android-host change needs host unit/lint/build checks and a run on
  `tab36` and/or `tv36`. Exercise the changed lifecycle/input path and identify
  emulator evidence separately from physical hardware evidence. Use the
  [Android smoke workflow](../.github/workflows/android-smoke.yml) as a starting
  point, not proof that every new behavior was exercised. These profiles do not
  replace the [physical-device requirement](../CONTRIBUTING.md#when-a-device-run-is-needed).
  With the documented SDK/NDK prerequisites, the Android workflow's local checks are:

  ```sh
  bash tools/ci/check-android.sh aarch64-linux-android
  bash tools/ci/check-android.sh armv7-linux-androideabi
  ABIS=arm64-v8a,armeabi-v7a bash tools/sync-host.sh
  (cd hosts/android && ./gradlew testDebugUnitTest lintDebug assembleDebug)
  ```

Before finishing, run the required minimum from [AGENTS.md](../AGENTS.md),
plus the affected checks and Android run above.
For host-side merge validation, [tools/check.sh](../tools/check.sh) runs the
full lint, library/app test, dependency, tooling and portable-build suite.
[Windows validation](../tools/build-windows.ps1) uses the same
[Rust command plan](../tools/ci/check-plan.py). Both select the same library
and app test-support features, ordinary app targets, exact isolated repair,
inspection-display, guide-latency and busy-reader scenarios, portable wasm builds
and normal app build.
Ordinary tests share one Cargo invocation and feature graph. Linux CI runs the
same plan as two parallel jobs, `tools/check.sh <tier> app` and
`tools/check.sh <tier> core`: the app part runs iptv-app's `app` and
`native_player` harnesses (six scenarios at a time on Linux), the timing checks that reuse them, the
browser application-stack and SQLite store lints and tests, the runtime's portable tests, rustdoc and the app build
(to even out the two jobs), the core part everything else. Each Linux part keeps its own Rust cache. Both use the same packages and features, so they build one
dependency graph. Run `tools/check.sh` without a part to run the whole plan locally.
Examples are checked
by Clippy's `--all-targets` pass, without linking them in the test or coverage pass;
doctests run explicitly in the host checks.
Host workflows upload `rust-timings-*` artifacts with Cargo's compilation/linking
reports so cache and build-plan changes can be compared on subsequent runs.
Every Rust test invocation explicitly uses `--format=pretty`, so Linux, macOS
and Windows logs show each test name and its result instead of quiet progress dots.

Inspect the shared commands without running Cargo:

```sh
python3 tools/ci/check-plan.py list
python3 tools/ci/check-plan.py list --json
```

The runner streams child output directly and stops at the first failed command.
The wrappers retain platform setup and additional gates: Linux/macOS run formatting,
dependency auditing and shell/Python/Kotlin tooling checks; Windows keeps its
Win32 chrome/pointer and executable-icon checks. Equal command plans do not imply
equal native coverage. The real EGL/decode unit tests and the GTK native-player
integration harness are compiled only on Linux; Xvfb/GTK coverage and performance
journeys remain Linux lanes. This consolidation adds no Windows decoder/GUI test.
Packaging/release changes additionally follow the release contract; targeted
commands do not replace those gates.
The [validation tiers](ci.md) describe when CI runs additional Android and Windows
builds, coverage, parser fuzzing, [Android emulator smoke](testing.md#disposable-android-validation)
and package checks. Provider/parser changes need their selected fuzz lane as well
as ordinary tests.

The portable crates built by the full check are:

<!-- portable-crates:start -->
`iptv-core`, `iptv-presentation`, `iptv-nav`, `iptv-settings`, `iptv-epg`, `iptv-providers`,
`iptv-guide`, `iptv-import`, `iptv-search`, `iptv-library`.
<!-- portable-crates:end -->

The [planner tests](../tools/ci/test-check-plan.py) check features, locked
commands, named output, exact ignored filters, streamed execution and fail-fast
behavior without compiling Rust. Cargo metadata also enforces at most two
integration-test executables per crate: add scenarios as modules in an existing
harness. Memory cases use child processes to retain isolated allocation counters
while sharing one link. The [check-parity tests](../tools/ci/test-check-parity.py)
verify wrapper delegation, this portable inventory, coverage arguments and this
map's local links. They run on Linux, macOS and Windows; they do not execute
the Rust commands or prove the semantic completeness of an impact assessment.

## See a view change

`tools/ui-shot.py` saves pictures of the UI on a hidden display, so a view
change can be looked at before it is pushed. It takes them two ways.

A page state is one real page and its store on synthetic in-memory data,
mounted by name without the rest of the app
(`crates/iptv-app/src/test_support/pages.rs`):

```sh
tools/ui-shot.py list                                   # the states
tools/ui-shot.py render sync-share                      # target/ui-shots/sync-share@1280x720.png
tools/ui-shot.py render sync-share --size 1920x1080 --size 360x792
tools/ui-shot.py render                                 # every state
tools/ui-shot.py watch sync-share                       # again after every source or asset change in crates/ or vendor/ that builds
tools/ui-shot.py watch sync-share --window               # and a live window, replaced after each build
```

The guide, the player and the play bar reach the runtime through the window
root and have no page state. For those, `app` starts the whole app on a
generated library (the `guide_window_preview` example), presses the keys
given, and saves the screen:

```sh
# Into the grid, play the channel, open the player, show the play bar, move right.
tools/ui-shot.py app play-bar Return Return wait:5 Return wait:2 Return shot:bar Right
# target/ui-shots/app-play-bar.bar@1280x720.png and app-play-bar@1280x720.png
```

A step is a key (`Return`, `Down`, `Escape`, `m`: a keysym name),
`wait:SECONDS`, or `shot:LABEL` for one more picture on the way; the last
picture is taken when the steps end. Channels play the synthetic streams of
`fixtures/hls` (`bash tools/make-hls-fixtures.sh`); in a worktree without
them, pass `--streams` the main checkout's `fixtures/hls`. Those streams
are 30 s long and then end, so a script that waits longer pictures an ended
stream. The steps are
timed, not checked: a step that needs loading or playback wants a `wait`
after it, and a picture that shows the wrong screen usually needs a longer
one. A debug build shows the key-timing line in the guide's header.

Both need `sway`, `dbus-run-session` and the pinned player runtime
(`AGENTS.md`); `app` also needs `grim` and `wtype`. The preview runs in a
headless sway session with a home, a runtime directory and a D-Bus session
of its own, so nothing shows on the desktop, the viewer's profile, keyring
and portal are never reached, and several runs can go at once. The one
exception is `watch --window`: an ordinary window on your display and your
session bus (it follows the desktop's colour scheme), still on a private
home, as `tools/preview-guide-windows.py` runs. To compare a change, render
to two folders with `--out` before and after it.

What a picture is and is not:

- It is the page as GTK draws it on Linux, with GTK's software renderer and
  fixed font settings. On one machine a page state gives the same pixels
  for the same commit, so a difference between two pictures is the change.
  Another machine's GTK and font libraries can draw text a little
  differently. The whole app shows the clock and a moving video, so two of
  its pictures always differ there.
- A picture is taken once the bundled fonts are in and the window has
  stopped drawing. A page still drawing after 15 s (a spinner) is saved as
  it is, with a warning. A window that never paints, or whose fonts never
  arrive, fails. So does an `app` script in which the app ends, a step runs
  out of time or a picture is missing: none of that run's pictures is kept. A page that mounts nothing is not a failure:
  it is saved as its plain background, so look at the picture.
- A Linux window always reports a desktop. `--size 1920x1080` or
  `--size 360x792` shows the desktop layout at that size, not the TV's or
  the phone's own layout, and Android lays text out differently. Check those
  on a device or an emulator ([Testing](testing.md)).
- `watch` is not hot reload: each change is rebuilt and the page starts
  again in its named state, so scroll position, focus and typed text are
  lost.

Add a state in the pull request that adds or reshapes a page: a variant of
`State`, its name in `STATES` (and the table's length), its arm in
`PageFixture`, and a `mount_*` function that builds the store on a fake port
and returns the page's `layer`. Give it a page test in
`tests/app/page_states.rs` to keep the fixture working. The compiler checks
that every state can mount. Run the [architecture bless command](../crates/iptv-app/tests/app/architecture-data/README.md)
to refresh the generated test inventory.

## Place new behavior

Keep durable selection, transitions and policy in the appropriate portable
domain model. Put native orchestration in a runtime domain module; adapters
own I/O and hosts own OS facts. Views project state and dispatch actions.
Keep the shared `Ui` and `Runtime` owners as wiring: a new feature should not
add a second global registry or scatter its state across unrelated modules.

Before review, identify which of these contracts the change affects:

- Persisted data, historical migrations, repeated startup and restore.
- Source/content identity, cancellation, stale completion and owner teardown.
- Credential/logging boundaries and synthetic test evidence.
- Capability/permission changes and admission checks after UI rendering.
- Focus restoration, accessibility labels, translations and enlarged text.
- Persistent player lifetime and provider connection accounting.

Run `python3 tools/ci/check-plan.py architecture` to check
[shell boundaries](../crates/iptv-runtime/tests/it/shell_boundary.rs),
[app architecture](../crates/iptv-app/tests/app/architecture.rs) and the catalog.
Use the [runtime architecture tests](../crates/iptv-runtime/tests/it/architecture.rs)
for internal runtime ownership. Change an allowlist only with an explanation of
why that dependency belongs there. Extract coordination incrementally when a
feature needs it; this map does not prescribe a wholesale rewrite.

## NSH pin

Patina pins a commit of upstream [`longbridge/nsh`](https://github.com/longbridge/nsh). The exact commit in
[`nsh.rev`](../nsh.rev) pins the framework crates, CLI and Android Java runtime.

`tools/bootstrap.sh` (or `./tools/bootstrap.ps1` on Windows) handles both
first-time setup and `nsh.rev` updates automatically, refusing to touch a dirty
checkout unless `IPTV_ALLOW_NSH_DRIFT=1`. With `IPTV_ALLOW_NSH_DRIFT=1`,
bootstrap leaves a dirty or drifted checkout at its current revision and builds
`nsh-cli` from that revision without syncing `nsh.rev`; unset the override
before re-running bootstrap to sync the pin.

To set up the sibling checkout and build the CLI manually from the Patina
repository root (a manual `cargo build` does not write bootstrap's
`.patina-nsh-cli.rev` verification stamp; run `tools/bootstrap.sh` or
`./tools/bootstrap.ps1` normally before relying on `--check-only` or
`-CheckOnly`):

```sh
git clone https://github.com/longbridge/nsh.git ../nsh-patina
git -C ../nsh-patina checkout --detach "$(cat nsh.rev)"
cargo build --release --locked --manifest-path ../nsh-patina/Cargo.toml -p nsh-cli
```

When the pin changes, re-run `tools/bootstrap.sh` (or fetch the new commit and
rebuild the CLI manually):

```sh
git -C ../nsh-patina fetch https://github.com/longbridge/nsh.git "$(cat nsh.rev)"
git -C ../nsh-patina checkout --detach "$(cat nsh.rev)"
cargo build --release --locked --manifest-path ../nsh-patina/Cargo.toml -p nsh-cli
```

After changing `nsh.rev`, run the headless contract tests first:

```sh
cargo test --locked -p iptv-app --features test-support --test app -- headless_contract::
```

If a test in `headless_contract::` fails, find the tests that rely on the old
behavior before changing the expected value.

NSH is a path dependency, so CI and `tools/check.sh` use `nsh.rev` to check the
checkout. `tools/check.sh` requires a clean checkout at that commit. Set
`IPTV_ALLOW_NSH_DRIFT=1` only while developing the framework locally.

The [vendored TV input adapter](../vendor/nsh-tv/README.md) consumes NSH's raw
key events and translates the Android TV scan codes that need transport.
[Raw key names for Android OK](https://github.com/longbridge/nsh/pull/2382),
[root dispatch](https://github.com/longbridge/nsh/pull/2414) and
[Android Back release](https://github.com/longbridge/nsh/pull/2344) support
Patina's TV input on upstream NSH. The Patina Android host owns the persistent
Media3 surface. When the software keyboard closes, Patina restores focus to
its remote listener. `iptv-nav` owns the app's navigation and press rules.

For dependency changes, follow the [runner lock update](release.md#locked-package-builds)
procedure and verify the Android TV input on a native host. Record both Patina
and NSH commit IDs in release candidate evidence. When reverting a pin, revert
its dependent application and runner changes together.
