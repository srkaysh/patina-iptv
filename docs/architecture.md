# Architecture

Start with the decision a viewer expects Patina to preserve. For example,
a viewer chooses **Record** on a game and enters a PIN. By the time the
write runs, focus may have moved, the listing may have changed or access
may have expired. The operation must still target the approved airing or
decline it. Each layer owns part of that guarantee.

| If you are changing… | Start here |
| --- | --- |
| A rule shared by several screens | [Choose its owner](#where-a-piece-of-code-belongs) and [compare the two designs](architecture/workflow-decisions.md#refactoring-scorecard) |
| A prompt, gesture, delayed reply or write | [Preserve the choice across a delay](#keeping-a-choice-across-a-delay) |
| A view, store, controller or window | [Inside the shell](#inside-the-shell) and [feature recipes](recipes.md) |
| An import, recording or other long-running operation | [The runtime](#the-runtime-in-brief) and [ports](#sans-io-ports) |
| A platform capability | [The host facade](#the-host-facade) and [the NSH boundary](#the-nsh-boundary) |
| A dependency or architectural limit | [Dependency rules](#dependency-rules), [existing exceptions](#where-the-code-departs-from-the-rules) and [checks](#how-the-boundaries-are-checked) |

[Agent rules](../AGENTS.md) summarize the checks for every change.
The [contributor map](development.md) links tasks to code and tests.
See [Terms](#terms) for the vocabulary used below.

### Subsystem guides

| Topic | Document |
| --- | --- |
| Decision ownership, workflow review and enforcement | [Sharing decisions across workflows](architecture/workflow-decisions.md) |
| The application runtime: owners, ports, store lanes, closing | [Application runtime and commands](architecture/runtime.md) |
| The versioned service boundary: queries, EPG inspection, guide repair | [Internal application service contract v1](architecture/service-contract.md) |
| Watching and recording over one provider connection | [Shared live inputs](architecture/live-inputs.md) |
| Recording jobs, parental admission, the on-demand catalog | [Recording, parental access and on-demand](architecture/recording-parental-vod.md) |
| Google Cast, AirPlay and the shared play bar | [Casting and playback transport](architecture/casting.md) |
| Encryption, backups and trust boundaries | [Security model](security.md) |

## Contents

- [The system in one picture](#the-system-in-one-picture)
- [Layers](#layers)
- [Dependency rules](#dependency-rules)
- [Where a piece of code belongs](#where-a-piece-of-code-belongs)
- [Crates](#crates)
- [Portability](#portability)
- [Sans-IO ports](#sans-io-ports)
- [State, views and actions](#state-views-and-actions)
- [Inside the shell](#inside-the-shell)
- [The runtime in brief](#the-runtime-in-brief)
- [The video layer](#the-video-layer)
- [Import, staging and publish](#import-staging-and-publish)
- [The NSH boundary](#the-nsh-boundary)
- [How the boundaries are checked](#how-the-boundaries-are-checked)
- [Where the code departs from the rules](#where-the-code-departs-from-the-rules)
- [Terms](#terms)

## The system in one picture

Who talks to whom while the app runs. [Layers](#layers) shows the same
crates by what they may depend on.

```text
  Host      Android (Kotlin, Media3)   desktops and iPad (libmpv)   Samsung TV (browser)
                 │ packages and starts
                 ▼
  Shell     iptv-app:  input ──► stores ──► views       tv.player, one persistent surface
                           │        ▲                        ▲
                  commands │        │ events                 │ loopback HTTP
                           ▼        │                        │
  Runtime   iptv-runtime: imports, the store, refresh,       │
            admission, recording ──────────────────► playback relay
                           │
                           ▼
  Adapters  network (iptv-net)   store (iptv-store-sqlite)
```

- **The shell draws and the runtime owns.** The shell (`iptv-app`) turns
  input into actions, keeps each feature's state in a store and renders
  views from the stores. The runtime (`iptv-runtime`) owns everything
  durable or long-running: the catalog, the guide, settings, imports,
  recordings.
- **Commands go down and announcements come back.** The shell sends the
  runtime named commands, and a command's result returns to its caller.
  What the runtime announces on its own, such as a changed catalog or
  schedule, arrives as `RuntimeEvent` values at one file,
  `wiring/runtime_events.rs`.
- **The player is a native component under the UI.** On native hosts it
  never receives provider credentials: it reads from a loopback relay in
  `iptv-net` ([The video layer](#the-video-layer)).
- **Samsung TVs have two packages.** `hosts/tizen-nsh` runs this same shell
  and runtime in the browser and is experimental. `hosts/tizen` runs the
  bridge, a smaller application in `iptv-web`, which is the supported app
  on Tizen 5.5.

## Layers

A layer is defined by the question it answers, and a crate belongs to one
layer. How code builds does not decide where it goes. Plain Rust that
compiles for `wasm32-unknown-unknown` is a constraint several layers share
([Portability](#portability)). Treating it as a layer is how one crate came
to hold the XMLTV parser's byte budgets, the guide's focus rules, the
header's type sizes and the translations.

| Layer | The question it answers | Crates |
| --- | --- | --- |
| Domain | What is true about the content and the viewer's data, and what do the rules allow? | `iptv-core`, `iptv-providers`, `iptv-epg`, `iptv-guide`, `iptv-import`, `iptv-library`, `iptv-search`, `iptv-settings` |
| Adapters | How does one technology do the I/O that a port describes? | `iptv-cast`, `iptv-net`, `iptv-store-sqlite`, `iptv-sqlcipher-init`, `iptv-player-mpv`, the browser adapters of `iptv-web` |
| Application | Which operation runs, in what order, and who owns the result? | `iptv-runtime` |
| Presentation state | While a person operates a feature: what did they ask for, where are they in it, and what is shown? | `iptv-nav`, `iptv-presentation` |
| View | How is that laid out and drawn on this toolkit, which features are open, and who carries out the effects? | `iptv-app` (NSH), the bridge of `iptv-web` |
| Hosts | How is it packaged and started on one platform? | `hosts/android`, `hosts/tizen`, `hosts/tizen-nsh`, `iptv-tui` |

Presentation state and View together are the presentation. A screen is
presentation, not business logic: the business is the Domain's rules and the
Application's operations.

```text
  View                iptv-app                    iptv-web (bridge)
                        │    └──────────────────────────────┐
                        ▼                                   ▼
  Presentation state  iptv-nav            Application   iptv-runtime
                      iptv-presentation                    │
                        │                                   ▼
                        │                 Adapters      iptv-net  iptv-store-sqlite
                        │                               iptv-sqlcipher-init  iptv-player-mpv
                        │                               iptv-cast  iptv-web (browser adapters)
                        ▼                                   ▼
  Domain              iptv-core  iptv-providers  iptv-epg  iptv-guide
                      iptv-import  iptv-library  iptv-search  iptv-settings
```

Presentation state and Application are siblings. Neither can name the other,
and only a front end holds both. The bridge stands on presentation state,
the Domain and the browser adapters, without `iptv-runtime`.

What each layer holds:

- **Domain.** A program's times and whether it is live. Whether a past
  program can be replayed. A channel's content key, a favorites list, a
  parental policy, a recording job, an import's limits. A provider's request
  and the parsing of its response. A pipeline that puts requests in order
  through a port and owns nothing, as the import does, is Domain too
  ([Sans-IO ports](#sans-io-ports)).
- **Adapters.** reqwest and rustls, SQLite and SQLCipher, libmpv, the
  browser's fetch and IndexedDB. One technology each, behind a Domain port
  or a declared contract.
- **Application.** Importing off the UI thread, staging and publishing,
  when a guide is fetched again, the store's lanes, who owns a recording,
  parental admission. It owns threads, connections and results, issues each
  operation's identity, and speaks in named commands and events with its
  own result types
  ([The runtime in brief](#the-runtime-in-brief)).
- **Presentation state.** `iptv-nav` turns a key and its press phase into an
  `Action` for a `Context`. `iptv-presentation` has one module per feature,
  each around its state holder, with the functions that compute its display
  data, and the localization those functions use: the message catalog,
  plural rules, calendar names and the clock's labels. Both front ends
  share these decisions: `iptv-nav` says what the viewer asked for, and
  `iptv-presentation` what that does to a feature's state. Each front end
  keeps its own routing; the bridge lists its deliberate
  [differences](../hosts/tizen/README.md#differences-from-the-android-tv-app).
- **View.** Views, geometry, type and color on one toolkit. A front end
  turns platform input into keys, keeps the navigation (each front end has
  its own set of features), routes each action to the holder on top, and
  carries out the effects the holders return. `iptv-app` is also
  the composition root: it builds the runtime with its ports
  ([State, views and actions](#state-views-and-actions)).
- **Hosts.** The Kotlin host and Media3 player, the Tizen page and its
  player, the package for each platform, the optional terminal host.

The same shape elsewhere:

- [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk/blob/main/ARCHITECTURE.md)
  keeps its timeline and room list in a `matrix-sdk-ui` crate above the SDK,
  because clients with no person operating them do not need it, to keep
  compile times down, and so that it uses only the lower crate's public API.
- [Crux](https://github.com/redbadger/crux/blob/master/docs/src/overview.md)
  and [stremio-core](https://github.com/Stremio/stremio-core/blob/development/README.md)
  share a Rust core of state, events and effects under thin front ends. The
  front ends carry out the effects.
- The [Elm guide](https://guide.elm-lang.org/webapps/structure.html) builds
  each module around a central type and warns against splitting state,
  transitions and display into separate modules.
- Android's [state holder guide](https://developer.android.com/topic/architecture/ui-layer/stateholders)
  separates state a holder owns from UI element state, and business logic
  from UI logic.

## Dependency rules

| Layer | May depend on | May use | Never |
| --- | --- | --- | --- |
| Domain | Domain | Plain Rust. Time, randomness and I/O arrive as arguments or through a port. | I/O, a clock, an async runtime, a toolkit, the message catalog, any other layer |
| Adapters | Domain, Adapters | Tokio and reqwest; SQLite. `iptv-store-sqlite` also builds for `wasm32-unknown-unknown` (SQLite through `sqlite-wasm-rs` on in-memory files the host persists in chunks, no SQLCipher); its tests run there with `tools/wasm-test.mjs`. `iptv-player-mpv` uses NSH native components, platform APIs and libmpv; its Android build contains only the wire contract and track parser. | Application, Presentation state, View |
| Application | Domain, Adapters | All I/O through `Ports`. Its default `native` feature holds the native ports (`iptv-net`, threads and Tokio) and the native-only services (recording, the playback relay); without it the crate builds for wasm32. Host JNI and credential brokers stay in the shell. | Presentation state, View, a toolkit |
| Presentation state | Domain | Plain Rust. Time and the language arrive as arguments. | I/O, a clock, Adapters, Application, a toolkit, points |
| Hosts | View and what it composes | A platform's own language and packaging. `iptv-tui` seeds a store for its synthetic playlist. | |
| View | every layer | `iptv-app`: NSH, the runtime and the player wire contract; platform APIs and adapters in `src/host` (`host/native`, `host/web`), with only `main.rs` outside it still holding a platform `cfg` (listed by the modules under `tests/app/architecture/`). The bridge: a JavaScript host; no NSH, no Tokio, no native adapters. | |

Rules that follow:

1. **One crate, one layer.** A crate that needs code from a second layer is
   two crates. A feature flag or a module name is not a boundary.
2. **One feature, one state holder.** A feature's module is built around one
   type that keeps its flow step, focus, viewport, editable input and
   operation tracking, and changes them together, so each invariant has one
   owner. `recording::Screen::reload` replaces the jobs, puts the focus back
   by job id and dismisses a confirmation whose job is gone, in one step.
   A holder is not split by kind of state, and a module is not split into
   state, transitions and display.
3. **What is shown is computed, not stored.** Display data comes from a
   function of the holder, the content, the time and the language. A fact
   that changes with time, such as whether a program is live, is computed
   when it is shown (`ProgramTiming`).
4. **Effects are values and time is an argument.** A holder does no I/O,
   reads no clock and never calls the runtime. It returns what it wants
   done and says when something is due; the front end sets the timer and
   calls back. Deadlines are on the caller's monotonic clock and program
   times on the wall clock. A timer's callback asks the holder again, which
   ignores a deadline a later event replaced (`ChannelNumber`). A read may
   ask a port for data it lacks, as the stored guide's older days are paged
   in: it records the request and answers with a loading value, and never
   waits.
5. **Application and presentation state meet only in a front end.** A
   runtime command takes Domain values and returns Domain values or the
   runtime's own result types, never a state holder or a form field. The
   front end takes what a holder needs out of a result. A holder keeps the
   identity of the request it waits for and ignores any other reply.
6. **An operation checks its own request.** A form may run the Domain's
   checks early to show an error as the person types. The operation checks
   again when the request is submitted, with what can have changed since
   (an authorization, a source replaced while the request waited), for
   every caller. A failure says in Domain terms which input was at fault;
   the form decides beside which field it shows.
7. **Values cross each boundary.** Below the presentation, a value a caller
   acts on is typed: a failure's kind, a missing listing, why a request was
   refused. A notice that is only shown may be a message id. No layer below
   the presentation translates, formats or compares a message, and a
   provider's own text is passed on unchanged. A front end tells a holder
   facts, not measurements: how many rows fit or that the window is
   compact, as the shell tells `vod::Screen` through `set_compact`, never
   points, a font or a color.
8. **Keys stop at `iptv-nav`.** It turns keys and press phases into an
   `Action` and reads no guide or playback state. A holder takes moves and
   never a key or an `Action`. The `Context` is the one value that crosses,
   and the front end derives it.
9. **Shared code means the same for every caller.** Share the
   classification and let each front end choose its response:
   `ProgramSelection::for_program` classifies OK on a program, and for an upcoming one the
   shell opens its details and the bridge shows when it starts. A host's
   choice enters shared code as a plain value (`ResultPolicy`, the play
   bar's idle delay), never as a test of which host is running. A
   toolkit-free holder is worth having for one front end too: what decides
   is the layer, not the number of callers.

## Where a piece of code belongs

Identify the inputs, the effect and the lifetime of each decision. A
workflow can cross several layers. Give each question one owner.

| Question | Owner | Example |
| --- | --- | --- |
| What does the platform support or report? | Host facade or technology adapter | A picker is available, a native player reported a position, or an OS alarm fired. |
| What is true of the content? | Domain | The schedule determines whether a channel or group is blocked. |
| Can this operation run now, and who owns its result? | Application runtime | Resolve a Sports recording against the current schedule and check admission. |
| Can this change still commit? | Runtime and the accepting writer | Validate the current grant and source incarnation against the selected target at the write boundary. |
| What does an input mean and what should the viewer see? | `iptv-nav` and `iptv-presentation` | Interpret a key, preserve focus by identity or derive an offer from explicit inputs. |
| Is the viewer still asking for this action in this window? | Shell store or coordinator | Drop a superseded reply, coordinate stores and decide where Back returns. |
| What should this control look like? | View | Choose layout, icons, animation and transient toolkit state. |

### Sharing an operation

1. **Follow the entry points.** Trace the ordinary action, retry,
   cancellation and disposal. A view may render a raw value. If several
   callers combine the same facts to make a decision, ask the owner to
   answer it. The owner should collect the inputs too.
2. **Name the whole action.** A manual playback refusal needs one notice.
   Use the [Cast command](../crates/iptv-app/src/wiring/cast_playback.rs)
   for that outcome. Silent callers can query eligibility without an
   effect. Keep a reactive read subscribed and recheck current state when
   acting.
3. **Preserve real differences.** Guide and Sports can share recording
   admission while keeping their selection behavior. Canceling a pending
   job, stopping a running capture and closing the app have different
   effects. A common verb alone does not justify sharing a workflow.
4. **Wire required dependencies at construction.** A caller must never
   need a later optional bind to make a required action work. Retain a
   working window lookup if replacing it introduces that obligation.
   Avoid copying state or injecting a callback per flag.

Prefer a small change to an existing owner. Before introducing a new
layer or crate, identify the consumer that needs it, the dependency it
removes and how callers will obtain the new operation.

### Example: selecting a replay

A viewer presses OK on a program that ended an hour ago.

| Layer | The question | Answered by |
| --- | --- | --- |
| View | Which key did the platform send? | `iptv-app/src/shell/input.rs`: `RemoteKey::Ok`, down then up |
| Presentation state | What did the viewer ask for? | `iptv-nav`: a short press in `Context::Guide` is `Action::Select` |
| View | Which feature is on top? | `input.rs` routes the action to the guide |
| Domain | Can this program be replayed? | `Program::can_replay`, from its start, now and the channel's archive days |
| Presentation state | What kind of selection is this, given what is playing? | `ProgramSelection::for_program`: `ProgramSelection::Replay` |
| View | What does this front end do with a replay? | `iptv-app` asks the runtime for the stream and changes the view mode |
| Application | Which stream is that, and may it play? | `iptv-runtime`: the archive stream, with a provider round trip where one is needed, after the parental check |
| Adapters | How is it fetched and decoded? | `iptv-net`'s loopback relay; `tv.player` |
| View | What does full screen look like here? | `iptv-app`: the same player laid out full screen, the card over it |

## Crates

The workspace has nineteen crates under `crates/` and the vendored
`nsh-tv`. [Dependency rules](#dependency-rules) govern their dependencies.

| Crate | Layer | Depends on (workspace crates) |
| --- | --- | --- |
| `iptv-core` | Domain | none |
| `iptv-settings` | Domain | none |
| `iptv-providers`, `iptv-epg` | Domain | `iptv-core` |
| `iptv-guide` | Domain | `iptv-core`, `iptv-epg`, `iptv-providers` |
| `iptv-search` | Domain | `iptv-core`, `iptv-epg` |
| `iptv-library` | Domain | `iptv-providers`, `iptv-epg` |
| `iptv-import` | Domain | `iptv-core`, `iptv-providers`, `iptv-epg`, `iptv-settings`, `iptv-library` |
| `iptv-nav` | Presentation state | none |
| `iptv-presentation` | Presentation state | `iptv-core`, `iptv-epg`, `iptv-library`, `iptv-providers`, `iptv-search`, `iptv-settings`; `iptv-guide` for tests |
| `iptv-cast` | Adapters | none |
| `iptv-net` | Adapters | `iptv-providers`, `iptv-import` |
| `iptv-store-sqlite` | Adapters | `iptv-core`, `iptv-providers`, `iptv-epg`, `iptv-import`, `iptv-library`, `iptv-sqlcipher-init` (native only) |
| `iptv-sqlcipher-init` | Adapters | none |
| `iptv-player-mpv` | Adapters | `iptv-core`, `iptv-net`, platform NSH components |
| `iptv-runtime` | Application | `iptv-core`, `iptv-epg`, `iptv-guide`, `iptv-import`, `iptv-library`, `iptv-providers`, `iptv-search`, `iptv-settings`, `iptv-store-sqlite`; `iptv-net` with its `native` feature |
| `iptv-web` | Adapters, and with its `bridge` feature View | `iptv-core`, `iptv-epg`, `iptv-guide`, `iptv-import`, `iptv-providers`, `iptv-search`; `iptv-nav` and `iptv-presentation` with `bridge` |
| `iptv-app` | View | every portable crate, `iptv-runtime`, `iptv-player-mpv`, `nsh-tv`, NSH; natively `iptv-net`, on desktops and handheld Android `iptv-cast`, on Apple hosts AVKit and AVFoundation, in the browser `iptv-web` and `iptv-store-sqlite` |
| `nsh-tv` (vendored) | View | NSH |
| `iptv-tui` | Hosts | `iptv-app`, `iptv-library`, `iptv-net`, `iptv-player-mpv`, `iptv-providers`, `iptv-settings`, `iptv-store-sqlite`, NSH |

What each crate owns:

- `iptv-core`: the values and rules more than one crate needs. Guide time,
  `Program` and the `Schedule` trait, lists by content key, organization,
  parental policy, recording jobs and rules, on-demand values, the
  add-playlist request and the import's report, player states and errors,
  tracks, host capabilities, import limits, message ids.
- `iptv-providers`: M3U, Xtream and Stalker clients mapped to one model, with
  stable content ids and credential types that redact themselves.
- `iptv-epg`: the incremental XMLTV parser, channel matching, and compact
  per-channel schedules.
- `iptv-guide`: the guide schedule built from imported channels and the EPG
  store, behind the `Schedule` trait of `iptv-core`, and stream resolution.
- `iptv-import`: the import pipeline that drives the two above, its ports,
  and when a stored guide is downloaded again.
- `iptv-search`: text folding, the channel and program indexes, and search
  history.
- `iptv-library`: playlist and guide identifiers, policy and list models,
  guide edits and repair values. SQLite re-exports its former model paths.
  Guide feed IDs are `iptv_epg::FeedId`; playlist IDs are
  `iptv_library::SourceId`.
- `iptv-settings`: one declarative schema that drives storage, backup,
  validation and the settings tree.
- `iptv-nav`: remote and keyboard input. Key events become short or long
  presses, and a keymap resolves them to actions for the current context.
- `iptv-presentation`: one module per feature, each around its state holder
  with its focus held by content identity: the guide, the player's panels
  and play bar, menus, the channel list, multiview and picture in picture,
  the wizard, search, the playlists and guide sources, recordings,
  on-demand, parental entry, settings. Also their display data and the
  localization: interface languages, the message catalog, plural rules,
  calendar names and the clock's labels.
- `iptv-cast`: native discovery and control of Google Cast and AirPlay
  receivers.
- `iptv-net`: the native network client (reqwest with rustls), the loopback
  playback relay and recording capture.
- `iptv-store-sqlite`: the encrypted catalog, guide and user data, staging
  and publishing.
- `iptv-player-mpv`: the `tv.player` contract and its libmpv implementation.
- `iptv-runtime`: the application services and the state they own.
- `iptv-app`: the NSH front end and composition root.
- `iptv-web`: the bridge, the supported app on Tizen 5.5.

`iptv-web`'s bridge is the app for TV web runtimes, where NSH's web
runtime cannot run (Samsung Tizen; see [hosts/tizen](../hosts/tizen/README.md)).
It runs the portable import, guide and list models in WebAssembly inside a
Web Worker: its `Fetch` adapter hands each request to the worker's
JavaScript, and a small executor polls the import after every delivery. The
page renders the views it emits, sends remote keys and plays streams with
the TV's native player. Its stored guide is an `iptv-epg` snapshot
(`GuideStore::to_snapshot`) rather than the SQLite store. Without its
`bridge` feature the crate is only the browser adapters, which is how
`iptv-app`'s web host takes it.

`iptv-sqlcipher-init` is the narrow native FFI boundary for the pinned database
library. It completes SQLite core initialization, invokes SQLCipher's idempotent
extra hook, then probes a fresh connection for the export auto-extension before
allowing store connections. Failed initialization stays an error; only successful
process readiness is cached, with no key, storage path or application owner.
The store crate denies unsafe code outside its browser VFS (`browser.rs`). Readers,
staging databases, private files and legacy snapshot conversion use the same
initialization boundary.

## Portability

Portability is a build constraint, not a layer. Domain and presentation
state crates must not depend on NSH or platform APIs, must not block, and
must build for `wasm32-unknown-unknown`.

On Linux, `tools/check.sh` builds every portable crate for
`wasm32-unknown-unknown` (the `PORTABLE` list in `tools/ci/check-plan.py`).
That build is what keeps platform code out of them. For the browser build of
the application stack ([Tizen NSH host](../hosts/tizen-nsh/README.md)) it also
runs the runtime's unit tests without its `native` feature and lints for
wasm32 the runtime without it, the shell with its web host, iptv-web's
adapters and the Tizen runner.

A browser TV runs the same shell and runtime as every other platform: the
application stack is built for the browser, not rewritten for it. A port is
added only where two implementations exist. Adapters execute and do not
decide: refresh timing, list building, admission and retry policy stay in the
portable crates or the runtime. In either Tizen package, JavaScript draws and
performs platform I/O; the bridge's page also handles setup, the keyboard and
the app lifecycle.

## Sans-IO ports

The portable crates never perform I/O. They describe it, and an adapter does
it. There are three kinds of port.

**Requests as values.** A provider client in `iptv-providers` builds an
`HttpRequest` and parses an `HttpResponse`. It never sees a socket.

**`Fetch`** (`iptv-import/src/fetch.rs`) is the network boundary of an import:

- `fetch(request)` sends a request and reads the whole body;
- `fetch_stream(request)` returns once the status is known and yields the body
  in chunks, for large playlists and XMLTV files;
- `elapsed()` is the adapter's monotonic clock, for an end-to-end deadline.

The adapter owns transport policy: TLS, timeouts, redirects, decompression.
`iptv-net`'s `NetClient` is the native implementation (reqwest with rustls);
tests use an in-memory fake. The trait does not require `Send` futures, so a
single-threaded web adapter would fit as well.

**Sinks** are where an import puts its results, so nothing large is held in
memory:

- `CatalogSink`: catalog rows (groups, channels, films, series) as they are
  parsed, in steps that succeed or fail as a whole;
- `GuideSink`: one feed's programs as they are parsed, with `finish_feed`
  or `discard_feed` at the end;
- `ProgressSink`: progress events for the import screen.

A `CancelToken` stops an import between requests, between chunks and while a
request is in flight. Time is a port too: every time-dependent function takes
`now` from its caller, which is why tests need no real waits.

## State, views and actions

State has four lifetimes, and each has one owner.

| State | Examples | Owner | Lasts |
| --- | --- | --- | --- |
| The content and the viewer's data | the catalog, the guide, favorites, settings, recordings | Application: `iptv-runtime`, stored through an adapter | across a restart |
| An operation in progress | an import, a guide refresh, a recording | Application | until it completes |
| Presentation state | the focused program, the open panel and its timer, a wizard's step and its input | the feature's state holder, held by the front end | while the feature is open, across view rebuilds |
| UI element state | a scroll offset in points, an animation's progress, a measured size | the view | until a rebuild |

One press through the shell:

1. **Input.** NSH reports a keystroke. `iptv-app/src/shell/input.rs` turns
   it into an `iptv_nav::RemoteKey` with a phase, a `PressDetector` decides
   short or long, and `Keymap::resolve` maps it to an `Action` for the
   current `Context` (guide, full screen, a menu, an editor).
2. **State.** `input::apply` routes the action to the feature on top. That
   feature's store changes its state. A store keeps its `iptv-presentation`
   holders (`Focus`, `ChannelList`, `Panels`, `Menu`) in private signals, so
   a transition is a method that is tested without a UI.
3. **Effects.** A holder answers with an outcome or an effect as a value
   (`browse::Outcome`, `panels::Pick`, `WizardEffect`). The shell carries it
   out: it tunes, sends the runtime a named command, or opens another
   feature. A command's result returns to its caller. What the runtime
   announces arrives as events at `runtime_events::apply`, which hands
   them on as values.
4. **Views.** Each region (header, rail, groups, grid, player panels)
   reads the facts it needs from its store and re-renders when they
   change. A view holds no state that matters after a rebuild.

Focus is restored by content identity, never by list index. A list can be
re-sorted, filtered or refreshed between two frames, so the state remembers
*which* channel or search result was focused. The last played channel is
saved the same way, by its content key.

### Keeping a choice across a delay

Separate **capability**, **eligibility**, **authorization** and **intent**.
A supported device can still have an expired airing. A valid PIN can
outlive a screen. A row can show a different program after a refresh.

| Boundary | What to preserve or recheck |
| --- | --- |
| Selection or gesture start | Capture the named action and stable target. For a recording, preserve the source incarnation, channel, original airing and deadline. A row index only describes layout. |
| Prompt or worker completion | Check that the request still owns the continuation. A confirmation belongs to one opening of a prompt, even if the same item is selected again. Keep the original deadline when advancing the recording start. |
| Acceptance | Check the current grant and stored identity at the writer. If the target was replaced, decline the old request. Never reconstruct it from current focus. |
| Publication | Deliver the result to the matching request, window or playback session. A stale callback cannot clear a newer operation. |

Use separate identities when expiration events differ. A catalog revision,
a window lifetime and a playback generation can change independently.
Keep the portable action, label and busy state in presentation. The view
renders them and submits the selected command.

Exercise the pure rule without the toolkit. In an integration test, hold
delivery, replace the target or revoke the grant, then release it. Assert
that the replacement was untouched. Pair it with an unchanged-target case
that succeeds exactly once. See the [recording scenarios](../crates/iptv-app/tests/app/recordings.rs)
and [workflow examples](architecture/workflow-decisions.md).

## Inside the shell

`iptv-app` is the front end on NSH, the UI toolkit
([The NSH boundary](#the-nsh-boundary)), and the composition root. Two NSH
words recur below. A **signal** is a reactive value: a view that reads one
re-renders when it changes. An **`Owner`** is the handle for a scope of the
view tree. A window's root `Owner` identifies the window, and what is
published on it is found by code running under it.

The shell's design in three rules:

1. **A feature's state lives in one store.** The store keeps its signals
   private. Nothing else writes them. This holds for every store.
2. **A view draws what its store hands it.** It reads facts and sends
   commands. It does not call the runtime. This holds in `screens/` and
   `library_ui/`. Views in `guide/`, `playback/` and `shell/` still depart
   from it in counted places.
3. **Other code reaches a store through a named function in `root/`.**
   `root/` also knows which window a call came from. `shell/` itself, which
   routes input and Back, may look a window's stores up directly. The
   feature trees (`guide/`, `playback/`, `library_ui/`, `screens/`) do not
   import one another.

Where a rule is not fully met, the counts are in
[Where the code departs from the rules](#where-the-code-departs-from-the-rules).

### Modules

All paths are under `crates/iptv-app/src/`.

| Module | Holds |
| --- | --- |
| `stores/` | One file per feature store. Also `ports.rs` (service ports every store may use), `window.rs` (the window set) and `fakes/` (in-memory ports for tests). |
| `shell/ports/` | The live implementation of each store's port, over the runtime or the host. `shell/ports.rs` holds the live service ports. |
| `root/` | Coordinators for workflows that span stores, and the named entry points other code calls. |
| `library_ui/`, `screens/` | Views for playlist setup, library editing, search, recordings, on-demand, settings. |
| `guide/`, `playback/` | Views and controllers for the guide and the player. |
| `shell/` | The root component (`app.rs`), input routing, Back, overlays, the menu and chooser views, desktop window chrome, startup views. |
| `wiring/` | The runtime owner and its events, settings, device facts, tasks, navigation. |
| `kit/` | Shared building blocks: localization, layout, type scale, toasts, list rows, and the `Kit` facts a view receives. |
| `host/` | The platform facade: `host/native` and `host/web`. |
| `test_support/` | Page-state fixtures, behind the `test-support` feature. |

```mermaid
flowchart TD
  keys["shell/input: keys"] --> root
  keys --> ctl
  views["Views"] -->|"read facts, send commands"| stores["Feature stores: stores/"]
  ctl["Controllers: playback/, guide/"] -->|"entry points"| root["root/: coordinators and the window boundary"]
  root -->|"finds the window's store"| stores
  root -->|"hooks"| ctl
  stores -->|"port traits"| ports["Live ports: shell/ports/"]
  ports --> runtime["iptv-runtime and the host"]
  runtime -->|"RuntimeEvent"| events["wiring/runtime_events.rs"]
  events --> root
  events --> ctl
  views -.-> root
  ctl -.-> runtime
  root -.-> runtime
```

Solid arrows are the design. Dotted arrows are paths that exist today and
are counted: guide, playback and shell views that call `root/`, and
controllers and coordinators that call the runtime without a port. Touch
reaches a store through its view's callbacks.

### A feature, end to end

Search is a typical feature. It is five files:

| File | What it holds |
| --- | --- |
| `stores/search.rs` | `SearchStore`: private signals, commands (`open`, `close`, `apply`), read-only facts (`is_open`, `read_screen`). It also declares `SearchPort` and `SearchHooks`. |
| `shell/ports/search.rs` | `LiveSearchPort`: `SearchPort` over the runtime and the host. |
| `stores/fakes/search.rs` | An in-memory `SearchPort` for window and controller tests. |
| `screens/search_view.rs` | The view: `layer(store, kit, touch, covered)`. |
| `root/search.rs` | Entry points such as `open(owner)` and `key(owner, action)`, and `hooks(owner)`, which builds `SearchHooks`. |

### Stores

A store owns the reactive state of one feature in its window. It is the
only writer of that state. Keep subscriptions, window liveness and effect
delivery here. Put portable transitions in the presentation holder and
shared content operations in the runtime.

- **Commands and facts.** A store exposes typed commands and read-only
  facts. Its signals are private to its module.
- **A port for I/O.** A store that needs the runtime or the host declares
  one narrow trait beside itself (`SearchPort`) and receives an
  implementation at construction. It may name value types of the runtime
  and the host. It never holds the runtime.
- **Hooks for other features.** What a store needs from another feature
  arrives as a callback in its hooks struct: a fact (`playing_channel`), an
  operation (`watch`), or a reaction (`return_to_browse`). The code that
  assembles the window fills them in. A store does not import another
  store.
- **Shared service ports.** Four ports in `stores/ports.rs` are available
  to every store. Their live implementations are in `shell/ports.rs`:

| Port | Purpose | Live implementation |
| --- | --- | --- |
| `TaskPort` | Spawn local async work bound to the app task owner | `LiveTaskPort` (`wiring::tasks::spawn_in_app`) |
| `NoticePort` | Deliver typed `StoreNotice` values as localized toasts | `LiveNoticePort` (`kit::toast::notify`) |
| `KeyboardPort` | Dismiss the on-screen keyboard | `LiveKeyboardPort` (`kit::input::dismiss_keyboard`) |
| `ClipboardPort` | Read plain text from the platform clipboard | `LiveClipboardPort` (`nsh_core::prelude::clipboard_string`) |

The architecture checks discover conventionally named store, page and port
files. The [records README](../crates/iptv-app/tests/app/architecture-data/README.md)
describes the ownership overrides and public API limits.

### Views

A view is a function from a store to elements. It takes its store, the
`Kit` (theme and input facts) and a few callbacks:

```rust
// screens/search_view.rs
pub(crate) fn layer(
    store: SearchStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement
```

The rule: a view does not look anything up, write another feature's
state, or call the runtime. The views in `screens/` and `library_ui/` meet
it, and a check holds them at zero. Views in `guide/`, `playback/` and
`shell/` still call `root/` and, in counted places, the runtime or
settings. Three views also combine assembly with drawing: the main shell
in `shell/app.rs`, the secondary player window in
`playback/player_windows.rs`, and the startup splash in
`shell/startup_view.rs`.

### Windows and the window set

The app has two kinds of window. The main window has every feature. A
secondary player window, opened on a desktop, has its own guide and its
own player presentation over one of the main window's player surfaces. It
has no playlist setup, settings, recordings or cast. It is not picture in
picture, which shows the main player in a second window
([The video layer](#the-video-layer)).

Each window publishes one typed `WindowSet` (`stores/window.rs`) on its NSH
`Owner`:

- `WindowSet::Main(MainStores)` holds every store.
- `WindowSet::Secondary(SecondaryStores)` holds the `shared_stores!`
  list: the window's own channel list, chooser, chrome, guide, media,
  menu, organization, panels, parental, picture in picture, play bar,
  player and search stores, a picker, and the parent's `shared` and
  `player_windows` handles.

`shell/app.rs` builds both. A secondary window first installs a marker
that hides the parent's set (`WindowSet::begin_secondary`), then builds its
stores, then publishes them. Until then a lookup on the new window's
`Owner` answers "not ready", so code running under the new window is never
handed the main window's stores by accident. The builder takes what the
window shares by naming the parent's `Owner`.

### `root/`: coordinators and the window boundary

`root/` does two jobs.

**Coordinators** own workflows that span stores. A live tune passes
parental admission, capacity reservation and playback; that sequence is in
`root/live_tune.rs`, not in any one store.

**Entry points** are how code outside `shell/` reaches a store. A caller
such as the play bar, a panel or a key handler knows only which window it
is in. It
passes that window's `Owner`, and the entry point finds the store:

```rust
// root/search.rs
fn store(owner: Owner) -> Option<SearchStore> {
    owner.run(WindowSet::lookup).search()
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn picking(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.picking())
}
```

The store can be absent: the window may have closed, may still be under
construction, or may be a secondary that has no such store. Each entry
point decides once what absence means for its operation (do nothing,
`false`, `None`). Callers do not repeat that decision.

This boundary is permanent. The
[caller ledger](../crates/iptv-app/tests/app/architecture-data/root-caller-ledger.tsv)
records the entry points kept because their callers can run in either
kind of window or after a window closed, with those callers and the
reason. A hook built in `root/` may call a controller, which is how one
feature triggers another's workflow.

### Controllers

A controller coordinates a workflow over time: when to read a fact, write
state, or arm a timer. Seeking, browsing while playing, the player's key
handling, multiview, picture in picture and the stream lifetime are
controllers in `playback/`. List navigation is one in `guide/lists.rs`.

Controllers take the window's `Owner` and reach stores through `root/`.
Some still call the runtime directly, in counted places. Three hold what
they use, because their callers can supply it: media and pacing receive
the selected native `Stream`, and the picker receives its window's
chooser, media and shared handles.

### The context menu and the chooser

Two features serve the others. The context menu acts on whatever is
focused (a channel, a program, a group), and the chooser presents a
list another feature hands it. Both are hubs by design.

The menu's items and their order are curated in
`iptv-presentation/src/menu.rs`. `MenuStore` (`stores/menu.rs`) decides
availability, focus, closing and dispatch through the hooks built in
`root/menu.rs`. A new item is edited in those three files: its declaration
and placement, then its label, availability and dispatch, then its hook
and the wiring for it.

### Runtime events and wiring

`wiring/runtime_events.rs::apply`, with its test module, is the only
place that handles `RuntimeEvent` variants. It calls entry points in
`root/` and the controllers. `wiring/` also holds the runtime owner,
settings wiring, device facts and the task spawner.

`wiring::runtime_owner::runtime()` is the ambient way to reach the
runtime. Do not add calls to it. Stores, `screens/` and `library_ui/` have
none, and the calls elsewhere are counted and may only fall. New runtime
work goes through a store's port.

### The host facade

The shell's platform code lives in `iptv-app/src/host`: `host/native`
(desktops, iPad, Android: key stores, private directories, OS recording
schedulers, the libmpv components, the local time zone) and `host/web` (a
browser TV, over `iptv-web`'s adapters: the page's fetch, the cooperative
executor, and the browser store on IndexedDB chunks in `host/web/store.rs`,
the one shell file that names the store adapter). `hosts/tizen-nsh` builds
the shell for Samsung TVs on the external NSH platform nsh-platform-tizen
(its own workspace and lockfile, built by its `build.sh`). Screens ask the host's facade (`crate::host`) for platform facts
instead of using `cfg`. The platform checks under
`crates/iptv-app/tests/app/architecture/` list the files that still have one.
`iptv-tui` runs the same shell in a terminal on nsh-platform-tui. CI builds
the terminal host for local use.

Expose platform facts through the facade. For example, the host can report
whether a file picker is available. The feature decides whether an action
requires a new file or can continue with an existing selection. Keep the
picker interaction and its resource lifetime on the host. Test the choice
with supplied facts before considering a new adapter.

### More than one app root

Two app roots in one process can share a profile while each owns its runtime
and player bindings. Each root owns its registration in the shared host-stop
registry, and host stop waits for all live roots' queued writes within one
deadline. A count of ready roots keeps the shared desktop diagnostic sink
available to surviving roots. A restore worker holds a suspension while it
replaces the data directory, and the sink reopens when the last suspension ends
if a ready root remains. Each mounted player binding contributes its own source
observation to the process count for its surface. The desktop tests exercise
overlapping roots. Android activity recreation exercises consecutive roots, and
Android overlap remains unverified. See the
[process static inventory](../crates/iptv-app/tests/app/two-roots-statics.md)
and [two-root tests](../crates/iptv-app/tests/app/two_roots.rs).

### Where a change in the shell goes

[Feature recipes](recipes.md) walk through common changes from code to tests.

| To | Edit |
| --- | --- |
| Change what a screen draws | Its view file. |
| Add a feature | The store in `stores/`, its field in `MainStores` (and in `shared_stores!` if a secondary window needs it), its construction in `shell/app.rs`, and its entry points in `root/`. |
| Change a feature’s state or rules | Keep reactive state in `stores/`. Use the [owner table](#where-a-piece-of-code-belongs) for portable decisions and shared operations. |
| Call the runtime or the host from a feature | Add a method to the store's port trait. Implement it in `shell/ports/` and in `stores/fakes/`. |
| Let one feature read or trigger another | Use a named decision or command from the owning feature. Supply the hook at window assembly in `shell/app.rs` or via `hooks(owner)` in `root/`. |
| Add a workflow across several stores | A coordinator in `root/`. |
| Let a controller or key handler reach a store | An entry point in `root/` that takes the `Owner`. |
| React to something the runtime reports | `wiring/runtime_events.rs`. |
| Add a context menu item | `iptv-presentation/src/menu.rs`, `stores/menu.rs` and `root/menu.rs`. |
| Ask a platform fact | The `host` facade. No platform `cfg` outside it. |

When a shell edit changes a source inventory, run bless mode from the
[records README](../crates/iptv-app/tests/app/architecture-data/README.md)
and review the diff. New exceptions to the boundaries require an explicit
review.

### How the shell is tested

| Tier | What it runs | Where |
| --- | --- | --- |
| Store tests | One store on fake ports, with failure cases | `#[cfg(test)]` in `stores/*.rs` and `stores/fakes/` |
| Workflow tests | One coordinator over several stores | `#[cfg(test)]` in `root/*.rs` |
| Controller pins | A controller's order of writes, tracked reads and behavior after a window closes | `stores/fakes/playback_controllers_tests/` and the controllers' own test modules |
| Page tests | One real view and its store on in-memory ports, mounted in a named state at a given size and idiom. They exist for on-demand, Guide Assign, Settings and Sync devices. | `tests/app/page_states.rs` |
| Scenarios | The whole app, headless, on synthetic fixtures, each in its own process. They cover shell navigation, input routing and runtime integration. | `tests/app/` |

[`test-tiers.tsv`](../crates/iptv-app/tests/app/architecture-data/test-tiers.tsv)
lists the store, workflow, page and scenario tests the scanner recognizes.
Page tests and the native preview share one entry point,
`iptv_app::mount_page_state`:

```sh
cargo run -p iptv-app --features test-support --example page_state -- vod-loaded
```

`tools/ui-shot.py` renders the same states to pictures on a hidden display
([See a view change](development.md#see-a-view-change)).

## The runtime in brief

`iptv-runtime` is the application layer. It builds and tests without NSH or
the player. [Application runtime and commands](architecture/runtime.md) has
the detail; the points a shell change needs:

- **One owner, no ambient owner.** Every operation is given the `Runtime`
  it acts for. The shell holds one `Rc<Runtime>`.
- **`Ports` is the whole I/O boundary.** The shell constructs
  `Runtime::new(Ports)` with network, execution and entropy
  implementations. Native builds use `iptv-net` and threads. The browser
  build uses a cooperative single-thread executor.
- **Commands take and return values.** A command takes Domain values and
  returns Domain values or the runtime's own result types. Store records,
  connections and worker handles stay private.
- **On native hosts, no SQLite on the UI thread.** A writer lane and a
  read-only lane each own a connection to the encrypted catalog. The
  browser build runs its lanes in turns on one thread.
- **Late replies cannot cross owners.** Work that leaves the UI thread
  carries its owner's services and epoch. Closing first stops admission and
  then drains accepted writes.
- **Part of it is a versioned contract.** Queries, EPG inspection and guide
  repair are [service contract v1](architecture/service-contract.md).
  Everything else is internal and may change.

## The video layer

There is one persistent player surface under the UI
(`iptv-app/src/playback/video.rs`). It is a native component named `tv.player`:

- on Android the Kotlin host (`hosts/android`) registers it, on Media3;
- on Linux, macOS, iPad and Windows `iptv-player-mpv` registers it, on libmpv.

Both sides implement the same contract of props (`source`, `paused`,
`pictureSize`, track choices, volume) and events (`state`, `size`, `error`,
`position`, `tracks`), summed up at the top of `video.rs`.

The contract is declared once, in `iptv-player-mpv`. `props.rs` names each
prop and nested field with its wire name; the serialized snapshot, the shell's
typed bindings and the names the shell and the mpv adapter use are all
generated from that declaration. `events.rs` holds the typed `PlayerEvent`
that the mpv adapter writes and the shell reads from either host. The Kotlin
host keeps its names in one file (`PlayerContract.kt`), and two synthetic JSON
fixtures (`iptv-player-mpv/fixtures`) hold the hosts together: the Rust tests
read and write them exactly, and the Kotlin test hands every fixture prop to
`setProp`, failing on a name it does not know, and compares every fixture
event with what the host emits. The shell supplies the playback transport
policy when registering the player.

The invariants:

- **Modes change layout only.** Guide preview, full screen and overlays are
  the same player laid out differently. Changing mode never recreates it.
- **Never hide, detach or re-parent the player view.** On Android that
  destroys its video surface. A surface with nowhere to show shrinks to
  nothing instead.
- **Multiview** adds one more `tv.player` per further tile while it is open
  and drops it when the tile goes. Surface 0 stays.
- **Picture in picture on the desktops** shows surface 0's player in a second
  window through the `tv.pip` view. There is no second player and no second
  stream (`mpv/pip.rs`).

Players never receive provider credentials. Each player talks to a loopback
relay in `iptv-net` (`playback.rs`), which fetches the stream, its redirects
and its HLS or DASH subresources, and scopes identity headers to the stream's
origin. Android reaches the same relay through JNI (`android_transport.rs`).

`player.rs` drives playback: it resolves a channel to a stream, feeds it to a
surface, and runs the health machine, `iptv_presentation::playback_health::Health`
(retry with backoff, stall detection, the error and waiting overlays).

Sharing one provider connection between watching and recording is in
[Shared live inputs](architecture/live-inputs.md). Remote playback is in
[Casting and playback transport](architecture/casting.md).

### Playback selection and live history

In the main window, `root/live_tune.rs` gives each choice an identity and
a history policy before admission. The player can keep showing one channel
while another waits for a PIN or capacity. The portable
`iptv_presentation::playback::Selection` tracks both the waiting choice and
the admitted session. It takes accepted health changes and returns the
choice's outcome and any history entry due. A repeated Ready cannot earn
a second entry.

`playback/player.rs` applies the history decision.
`root/live_tune/selection.rs` routes the outcome to Sports and handles
Previous. Sports owns the game, its confirmation question and the layout.
For **Watch live** and **Start from beginning**, publishing the admitted
feed fills the window. Ready shows the playing panel. Reusing an already
playing feed after authorization needs no new Ready.

The host sends a foreground resume once. `LiveTuneEpoch` keeps that
request with the session still on screen across successive PIN checks
and Sports verification. A reservation takes responsibility for restoring
the displaced stream until the new source takes over. An existing
multiview tile reopens against its own session and prepares independently
of the main window's choice.

An explicit **Try again** can earn the uncommitted channel entry on the
next Ready after a failed or superseded start. The retired game stays
retired. A foreground resume alone earns no such entry.

Ordinary live TV enters history at admitted start. A live game waits for
its first Ready. Replays add no live entry. The player keeps its channel
history private and provides separate operations for clearing it in
Settings, forgetting a removed source and adopting the early startup
stream. Adoption matches the channel by key when the guide arrives,
keeps the open stream and seeds Previous without rewriting the saved
channel. The normal Recently Watched update still runs once.

## Import, staging and publish

An import never writes to the live catalog while it downloads.

1. **Stage.** The runtime starts the import off the UI thread. It creates a
   `CatalogStage`, a private scratch database opened through the store so that
   it is encrypted with the same key. `iptv_import::import_source_into` streams
   rows into it through `CatalogSink`.
2. **Publish.** Only when the whole import has passed does
   `Store::replace_catalog_stage` copy the stage into the store, in one
   transaction. Readers see the old catalog or the new one, never a mix.
3. **Guide.** The EPG works the same way: `import_epg` streams programs into
   an `EpgStage` (its own file, written by its own thread in bounded batches),
   and `Store::replace_epg` publishes it in one transaction.

A failed or canceled import publishes nothing: the stage is dropped and its
file deleted, and a new source is stored only once its first import succeeded.
A crash can leave a stale stage file, which is removed at the next start. A
stored source's channels and guide are on screen before its refresh reaches
the network, and stay when the refresh fails. Whether a stored guide is
downloaded again is decided by `iptv_import::plan_startup` from the
`epg.update_*` settings.

## The NSH boundary

NSH is the UI toolkit: a retained shadow tree with signals, laid out and
drawn by a native host per platform. The shell and player component adapter
depend on it; the application runtime does not import it.

- `nsh-core` and `nsh-base` are used on every platform. The platform crates
  (`nsh-platform-linux`, `-macos`, `-ios`, `-windows`) are target-specific
  dependencies. Android's platform crate is pulled in by the generated runner.
- `#[native_module]` in `lib.rs` registers the `App` component.
  `#[native_components(<platform>)]` registers `tv.player` for each libmpv
  platform.
- `nsh package` generates a runner workspace under `crates/iptv-app/.nsh/`
  that links the app library. That workspace has its own lock,
  `tools/ci/package.Cargo.lock`. Windows is the exception: it ships the app
  crate's own executable, with no generated runner.
- The [pinned NSH checkout](development.md#nsh-pin) is a path dependency at `../nsh-patina`. CI and
  `tools/check.sh` use the exact commit in [`nsh.rev`](../nsh.rev). The vendored `nsh-tv`
  decoder reads NSH's raw keyboard events; `iptv-nav` owns Patina's actions.

Which layer a model or a state machine belongs to is decided by
[the placement questions](#where-a-piece-of-code-belongs), never by the fact
that it is pure. Native application orchestration belongs in the runtime;
adapters own platform I/O.

## How the boundaries are checked

For a refactor, compare [caller responsibilities](architecture/workflow-decisions.md#refactoring-scorecard)
before and after. Inspect the changed paths behind the numbers. A shared
decision can gain an extra call while removing a repeated predicate.
Conversely, fewer calls can conceal an ordering requirement.

For every PR, follow the [test stability review](../AGENTS.md#testing--stability).
Include adjacent fixtures and helpers. A passing architecture check cannot
tell whether a recycled cell receives the wrong gesture or whether a
background write finished.

| Rule | Check |
| --- | --- |
| No cycles; a crate names only what its manifest lists | Cargo |
| Each workspace crate depends only on its allowed layers, and only the front ends depend on `iptv-presentation` | `tools/ci/test-layers.py` reads Cargo metadata, including dev, target-specific, renamed and optional dependencies |
| Only the bridge feature of `iptv-web` can name a state holder | `tools/ci/test-layers.py` enforces the feature edge, and the adapters-only wasm check builds without it |
| The portable crates compile for wasm32 with no platform crate | the wasm32 builds ([Portability](#portability)) |
| The runtime depends on and names only its listed crates, and no toolkit, shell or player | `iptv-runtime/tests/it/architecture.rs` |
| No file under `iptv-app/src/`, tests included, names the store adapter or handles a `RuntimeEvent` variant. The exceptions are the browser host (`host/web`, with `store.rs` its point of use) for the adapter, and `wiring/runtime_events.rs` with its test module for events. | [`shell_boundary.rs`](../crates/iptv-runtime/tests/it/shell_boundary.rs) |
| The host owns platform configuration and clocks. Store signals stay private. The records hold each store's API budget, window access and the shell's process statics. The coupling report counts the functions that take an `Owner`, calls into `root/` and direct runtime calls. | [Architecture tests](../crates/iptv-app/tests/app/architecture/) against the [checked-in records](../crates/iptv-app/tests/app/architecture-data/) |
| No shipped function takes the whole `Ui` or writes a signal through a UI handle; the trees without ambient service calls, root calls, owner parameters or view runtime references keep none | Architecture tests. The other trees' counts are reported, not limited |
| Mechanical inventories reflect the source | The architecture tests scan and refresh inventories with `IPTV_ARCHITECTURE_BLESS=1` |

The [records README](../crates/iptv-app/tests/app/architecture-data/README.md)
has the update commands. Store ownership, reviewed exceptions and ratchets
remain in the architecture tests. CI runs
[`coupling-report.py`](../tools/ci/coupling-report.py) on a PR's head and
merge base and attaches both sets of figures. The scanner reports changes in
feature dependencies, owner pairs, the per-tree architecture counts and other
coupling metrics for review.

## Where the code departs from the rules

These departures remain.

| What | Where it is today | Rule | Where it goes |
| --- | --- | --- | --- |
| A lookup that reads a file | In a browser package the first lookup of a language reads a package file inside `translate`, and a failed read stays an empty catalog | 4 | The host loads a language's catalog and hands it in; `translate` only looks up. |
| Untyped message IDs | `key` marks a string in `iptv_core::message`. Its type also admits unmarked sentences. | 7 | A typed message ID. |
| One crate in two layers | `iptv-web`: browser adapters, and behind `bridge` the bridge | 1 | Two crates, with one owner for the wasm entry points both workers call. It waits for the decision on the bridge's future. |
| Views that assemble | `shell/app.rs`, `playback/player_windows.rs` and `shell/startup_view.rs` combine assembly with drawing | [Views](#views) | Assembly apart from drawing, when one of them is next reworked. |
| Views that name the runtime or settings | Guide, playback and shell views, counted per tree in the coupling report | [Views](#views) | A fact on the view's store. |
| Runtime calls without a port | Coordinators, controllers and wiring that call `wiring::runtime_owner::runtime()`, counted per tree in the coupling report | [Runtime events and wiring](#runtime-events-and-wiring) | A method on a store's port. |
| Imports between feature trees | The pairs in `cross-screen-imports.tsv`, all from `playback/` into another tree | [Inside the shell](#inside-the-shell), rule 3 | A hook, or a move of the shared piece to its owner. The list may only shrink. |

Exceptions that stay, each with its reason:

- **The bridge has its own small application.** It does not use
  `iptv-runtime`: its import, guide refresh and stored snapshot are a few
  modules of `iptv-web` (`app`, `store`). It stays while the bridge is the
  supported app on Tizen 5.5 and retires with it.
- **`iptv-player-mpv` names NSH.** The player is a native view, so its
  adapter registers a toolkit component. The crate also declares the
  `tv.player` contract the shell and the Kotlin host follow
  ([The video layer](#the-video-layer)).
- **`iptv-app` holds host code.** It is the composition root, so it names
  adapters and platform APIs, inside `src/host`. Its browser host names the
  store adapter in one file, `host/web/store.rs`.
- **`iptv-tui` seeds a store directly.** It is an optional host for a
  synthetic playlist, not a second application.
- **Controllers take the whole window.** A controller's callers know only
  their window, and the controller needs that window's liveness and role
  checks. Giving controllers their stores directly was tried on seek,
  browse and key handling (#651): it removed no dependency and moved the
  lookups to the callers.
- **`root/` stays.** The entry points are the window boundary, not
  leftovers of a conversion.
- **The context menu is a hub.** Its item order is curated in one place.
  Letting each feature register its own items was prototyped (#654) and
  cost more code than it saved.

## Terms

Layers and state:

| Term | Meaning |
| --- | --- |
| Domain | Facts and rules about the content and the viewer's data. They hold for every entry point: a remote, a touch, the bridge, a background refresh, a recording. |
| Operation | Work that achieves a goal: import a playlist, start a recording, resolve a stream. It is the same whoever asks, and it checks its own request. |
| Operation identity | The value that ties a reply to its request. The Application issues it, and it stays unique while the runtime lives. |
| Host capability | A fact a host reports about itself, as a value: its platform, its decoder slots, whether it can record. The Domain's rules read it. |
| Message id | A message named by its English source text, as data, marked with `key`. Only the presentation translates or formats one. |
| Feature | One thing a person operates: the guide, the player's panels, the add-playlist wizard, recordings. |
| Presentation state | What exists only while a person operates a feature, with no toolkit in it. Both front ends share it. |
| State holder | The one type a feature's module in `iptv-presentation` is built around. It keeps the feature's state and changes it in one place. |
| Move | What a front end makes of an `Action` for the holder on top: a method call or a holder's own enum (`guide::Move`). |
| Event | What a holder is given: a move, a result the front end took from a runtime event, the time. |
| Effect | What a holder asks for, as a value: tune this channel, start this import, open this prompt. The front end carries it out. |
| Display data | What is shown, computed from a holder, the content, the time and the language by a function with no state of its own. |
| UI element state | State a view keeps for itself and loses on a rebuild: a scroll offset in points, an animation's progress, a hover. |
| Front end | A crate that draws on one toolkit and carries out effects: `iptv-app` (also called the shell) and the bridge. |
| Navigation | Which features are open and in what order, and where Back returns between them. Each front end keeps its own (`ViewMode` and the overlay list in `iptv-app`, `Mode` in the bridge). A holder asks for another feature through an effect. |

Inside the shell:

| Term | Meaning |
| --- | --- |
| Signal | NSH's reactive value. A view that reads one re-renders when it changes. |
| `Owner` | NSH's handle for a scope of the view tree. A window's root `Owner` identifies the window. |
| Store | The shell's owner of one feature's state: private signals around the feature's holders, with commands and read-only facts. |
| Port | A trait a store declares for the runtime or host work it needs. |
| Fake port | An in-memory implementation of a port, for store tests and page fixtures. |
| Hooks | Callbacks a store receives at construction for named facts, operations or reactions from other features. |
| Window set | The typed `WindowSet` a window publishes on its NSH `Owner`: every store for the main window, a smaller set for a secondary. |
| Coordinator | A module in `root/` that owns a workflow across several stores. |
| Entry point | A function in `root/` that takes a window's `Owner`, finds the store and answers once for the case where it is absent. A forwarder is one that only exposes a store member. |
| Controller | Code that coordinates a workflow over time: when it reads facts, writes state or uses a timer. |
| Crossing | One named dependency from a consumer to the owner of an operation, value or signal. The scanner lists every one. |
| Pin | A focused test that records existing behavior such as write order, a tracked read, or what happens after a window closes. |
| Page state | A named fixture that mounts one view and its store in a particular state. |

Inside a state holder, these words name the fields. They are a vocabulary,
not a reason to split the type:

- **flow step**: where the person is in a task (`wizard::Step`, `parental::Phase`);
- **focus**: which item an action applies to, restored by content identity (`recording::Screen::focus` is a `JobId`, a search result a `ResultId`);
- **viewport**: which part of the content is on screen (`Focus::window`);
- **editable input**: what has been typed or chosen and not yet submitted, with where its errors show (`wizard::FormValues`, `library::details::Form`);
- **operation tracking**: a request in flight (`busy`, `read_generation`, the identity of the import it waits for);
- **interaction policy**: timing rules of the interface (a panel's auto-hide, a held seek key, a digit entry's deadline).

"View model" is avoided: it means the derived value in some architectures
and the holder in others.
