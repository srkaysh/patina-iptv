# Architecture

A viewer selects **Record** on a game, enters a PIN and returns to a guide
that has refreshed. What should be recorded? The airing the viewer approved,
provided it still matches and the grant is current. Focus can move. A
playlist can be replaced under the same numeric ID. The writer has the last
opportunity to reject a request aimed at the wrong content.

**The domain defines what
the choice means. The runtime owns the operation. The shell owns the
interaction.** The same operation can serve a guide row, a Sports card and a
remote shortcut while each keeps its own selection and recovery behavior.

| Task | Start here |
| --- | --- |
| Add a feature or place a shared rule | [Five principles](#five-principles) · [Layer and crate map](#dependency-rules) |
| Handle a PIN, asynchronous reply or write | [Recording walkthrough](#keeping-a-choice-across-a-delay) · [Failure patterns](#recurring-failure-patterns) |
| Change a screen, controller or native integration | [Shell and windows](#inside-the-shell) · [Host boundary](#the-host-facade) |
| Change a worker, import or shutdown | [Runtime and ports](#runtime-and-ports) · [Publishing](#import-staging-and-publish) |
| Work on playback or recording | [Video](#the-video-layer) · [Recording and VOD](#recording-parental-access-and-vod) · [Shared inputs](#shared-live-inputs) · [Casting](#casting-and-playback-transport) |
| Review a refactor | [Lessons](#lessons-from-the-refactoring) · [Scorecard](#refactoring-scorecard) · [Checks](#how-the-boundaries-are-checked) |
| Change an inspection or guide repair API | [Internal service contract v1](#internal-service-contract-v1) · [Limits](#bounds-and-cancellation) · [Repair](#repair-lifecycle-and-completion) |

## Five principles

1. **Put the decision with the owner of its inputs.** Ask Schedule whether
   playback is eligible. Leave the choice of showing a notice or quietly
   skipping a resume to the caller. If a new input to a rule requires edits
   in several screens, those screens still share responsibility for it.
2. **Separate capability, eligibility, authorization and orchestration.**
   A working recorder, an available airing, a current grant and a window
   still expecting a reply are four independently changing facts.
3. **Offer a complete operation.** Opening a description requires
   remembering the airing. Capture it inside the open operation. Give
   genuinely different outcomes, such as Cancel and Stop, different names.
   Supply required dependencies at construction. A missed bind must never
   silently turn a required action into a no-op.
4. **Carry identity across waits and recheck authority at acceptance.**
   Preserve the selected target and intended action. Refresh facts that can
   expire. Check whether a result still belongs to the requesting window
   before displaying it, independently of whether a write committed.
5. **Measure what callers still have to know.** Trace setup, the normal
   path, refusal, cancellation, replacement and disposal. Include new
   callbacks, ordering, state and lifetime obligations in the comparison.

## Verification before review

After editing app source or scenarios, including test support, run this command
from the repository root.

```sh
python3 tools/ci/check-plan.py architecture
```

The command runs the runtime `shell_boundary::` suite first, then the app
`architecture::` and `catalog_lint::` suites. The runtime suite scans shell
references even behind a feature flag. App checks alone missed this in #1041.
Use the owning port or runtime operation when adding instrumentation.

Cargo can exit successfully on an empty selection. The command requires
a named passing test in each suite. Keep the dependency limits intact when correcting
a violation. See the [campaign assessment](plans/2026-12-15-phase-12-campaign-assessment.md)
for measured changes and remaining verification gaps.

## Keeping a choice across a delay

[Sports recording in #953](https://github.com/teng-lin/patina-iptv/pull/953)
illustrates why sharing the final start and stop times is insufficient.
The [workflow inventory](plans/2026-12-14-workflow-coupling-detailed-plan.md#61-group-findings-by-underlying-business-rule) compares the
entry points. The [original operation audit](https://github.com/teng-lin/patina-iptv/blob/b9350c94c4857e203e2cccf555c6309624e77876/docs/plans/2026-12-14-operation-audit.md)
preserves the reproduction steps and patches. Follow one request from
selection to publication.

| Boundary | Responsibility | If the world changes |
| --- | --- | --- |
| Guide or Sports | Capture the source incarnation, channel, original airing interval and title. Sports also keeps the verified matchup and subtitle, including its absence. | Moving focus cannot redirect approval. A selected guide gap must still be empty. |
| Presentation and shell | Offer actions, capture the intended command and associate a PIN or confirmation with one request. | Dismissal retires that prompt. A reply for it cannot confirm the next one. |
| Runtime | Check support and admission. Resolve each Sports lookup against one schedule snapshot. | After approval, use a fresh snapshot. Reject a changed game or superseded session. |
| Accepting writer | Recheck the grant, source incarnation and original listing in the transaction. | Changed capture padding leaves the original airing identity intact. Reject a replacement even if it reused the ID. |
| Store and view | Apply the result to its pending request and restore focus by job ID. | Closing a window retires its interaction. An accepted recording can continue. |

**Regression test.** Hold the write, replace the source under the same ID,
then release it. Assert that the replacement remains untouched. Repeat with
the original source intact and require one successful write. Exercise grant
expiry separately. Keep a UI test for prompt identity and direct tests for
[runtime admission](../crates/iptv-runtime/src/recordings/tests.rs) and
[SQLite acceptance](../crates/iptv-store-sqlite/src/recordings/tests.rs).

The same distinction applies to gestures. Capture the content under the
finger at press time. On release, verify the window, target and current
binding. A virtual row can display different content without changing its
position. A progress update on the same item may legitimately preserve the
gesture.

## Dependency rules

The arrows show control and data flow. Cargo dependencies follow the table
below. The front end is where presentation and application results meet.

```text
remote / touch → input router → feature store → presentation transition
                                     │  ↑             │
                             command │  │ result      └→ display facts → view
                                     ↓  │
                                  runtime ──→ ports ──→ storage, network, host
                                     │
                                     └→ independent events → shell wiring → store
```

| Layer | Workspace crates | Responsibility and allowed dependencies |
| --- | --- | --- |
| Domain | `iptv-core`, `iptv-guide`, `iptv-epg`, `iptv-library`, `iptv-import`, `iptv-providers`, `iptv-search`, `iptv-settings` | Content, identities, schedules, parsing, validation and policy. Domain dependencies only. Supply time and I/O as inputs or ports. |
| Presentation | `iptv-presentation`, `iptv-nav` | Focus, input mapping, display decisions, translated labels and transitions. Depends on domain. |
| Application | `iptv-runtime` | Content snapshots, operations, admission, persistence, cancellation and publication. Depends on domain and adapters. |
| Adapters | `iptv-store-sqlite`, `iptv-sqlcipher-init`, `iptv-net`, `iptv-player-mpv`, `iptv-cast`, `iptv-sync`, `iptv-tunnel`, `iptv-web` | Implement transport, storage and platform mechanisms. Depend on domain and adapters. The legacy web bridge has a feature-gated exception. |
| View and composition | `iptv-app`, vendored `nsh-tv` | Assemble windows, bind operations and render NSH views. Can compose all four layers. |
| Hosts and test support | `iptv-tui`, `patina-tizen`, `iptv-test-headless`, import fuzz targets | Hosts start the view and supply platform integration. The headless harness and fuzz targets have their own restricted dependency sets. |

The executable map in [test-layers.py](../tools/ci/test-layers.py) includes
target-specific, optional, renamed and development dependencies. Follow
the [development map](development.md) for entry points and the
[feature recipes](recipes.md) for worked changes.

### Where a piece of code belongs

- **A fact about content** belongs in the domain. A hidden channel and a
  channel blocked by parental policy have different meanings.
- **A decision about a durable operation** belongs in the runtime. It owns
  current content and can enforce the decision for every caller.
- **A decision about what a user sees or chooses** belongs in presentation
  when its inputs are explicit. For example, classify a selected program
  as live, replayable or upcoming once. The shell can open details and
  another front end can display a start time for the same upcoming item.
- **A question about this window** belongs in the app. Keep mounted state,
  reactive subscriptions, native handles and delivery to a live window here.
  Move a reusable rule out of a store without moving the whole store.
- **A question about the device** belongs at the host boundary. Return typed
  facts and errors so policy can be tested without the device. A provider's
  text or a translated label must never become an admission predicate.

Domain and presentation must remain nonblocking, free of NSH and platform
APIs, and build for `wasm32-unknown-unknown`. A rule can be tested without
NSH even when its runtime test needs native SQLite. Portability and
independence from the UI are separate properties.

### Choosing a pattern

| Problem | Use | Keep explicit |
| --- | --- | --- |
| Several surfaces ask the same question | A named query on the owner, backed by a pure rule when possible | Whether each caller needs a notice, a disabled control or a silent refusal |
| Callers must pair or order effects | A single command with a typed result | Acceptance, cancellation and who owns cleanup |
| A workflow can pause and resume | Named state transitions and a request or session identity | Which transition may publish, restore or supersede the result |
| A feature needs another feature’s operation | A narrow port or hook supplied at construction | The dependency and its lifetime, including intentional absence on secondary windows |
| A rule depends on a platform fact | A host adapter supplying a typed capability | Policy in the feature and resource ownership in the host |

Start with a real caller. Keep a direct call when it already expresses
the complete operation. Introduce a port when it isolates an effect or a
genuine variation. An event bus makes a required sequence harder to see.

### Workflow sites

A feature commands another feature only by calling a workflow's owner, or
from a registered leave. A **workflow site** is a function (a hook closure
belongs to the feature that builds it) that commands two or more other
features on one path. A function that sends one command per branch, such as
a key router, is not one. An **owner** is the one function or state machine
that runs a workflow's sequence and holds its rule, and anyone may call it.
A **leave** is a site kept as it is, with a reason: its callers run different
steps under different conditions and no cross-feature rule is copied. Owners
and leaves are registered by file and function in
[operation-owners.tsv](../crates/iptv-app/tests/app/architecture-data/operation-owners.tsv),
and [feature-map.tsv](../crates/iptv-app/tests/app/architecture-data/feature-map.tsv)
says which feature each source file belongs to. A file with no row is an
error, never skipped. The coupling report in CI lists first each function a
PR newly makes a workflow site outside the registry, and the PR description
answers each one: owner, leave with its reason, or fix. The list never counts
and never blocks: a count that may not grow was tried and deleted on
2026-12-10 because it conflicted on nearly every parallel PR. It reads
source, so it sees path calls and writes through a handle bound from another
feature's call, but not calls through a hook field, a trait object or a
macro.

### Review lines for new code in `iptv-app`

Four questions for a reviewer, asked of new code only. They do not call for
rewriting what exists.

1. **Facts by question, commands through an owner.** A feature asks another
   feature for facts by a named question. It commands across features only
   through a registered owner, or from a registered leave with its reason
   (see [workflow sites](#workflow-sites);
   [operation-owners.tsv](../crates/iptv-app/tests/app/architecture-data/operation-owners.tsv)).
2. **Outcomes by call, not by signal.** A discrete outcome goes through a
   synchronous call or hook, never a signal and an effect. NSH drops equal
   writes, coalesces a round's writes and runs subscribers after the
   writer's whole `Owner::run`, so a signal can lose or delay the outcome.
3. **Late binds need a gain.** A new late bind, or a lookup traded for a
   handle, needs a scorecard gain (see the
   [refactoring scorecard](#refactoring-scorecard)).
4. **Workflow state lives in a store.** New workflow state goes in a store
   with named questions, not in `root/` or `playback/`. Otherwise the tune
   and Sports pattern grows back.

A path removed from a tree stays removed with a zero-check from
[seams](../crates/iptv-app/tests/app/architecture/seams.rs). It takes the
names that may no longer appear and the trees where that holds. It follows
`use` aliases, groups and re-exports, ignores test code, and fails when a
name no longer matches where it is still expected, so a rename cannot make
it pass for nothing.

## Inside the shell

### State, views and actions

A **holder** in presentation owns the related transitions for one feature.
For example, reloading recordings replaces the jobs, restores focus by job
ID and dismisses a confirmation whose job disappeared. Compute display facts
from the holder, content, language and time. Do not keep a second mutable
copy of a derived answer.

A **store** in the app owns the signals for one feature in one window.
A signal is a reactive value. A view that reads it subscribes to changes.
Keep writes private to the store. Render from reactive reads and take fresh
reads when an action arrives. A view sends a typed action and stable target.
A controller coordinates effects across time.

For a change to Search, trace these files under
[`crates/iptv-app/src`](../crates/iptv-app/src/).

| Change | Start in | Responsibility |
| --- | --- | --- |
| Layout or touch target | `screens/search_view.rs` | Render facts, forward the selected identity and report available space. |
| Focus, editable query or results | `stores/search.rs` and the presentation holder | Keep the pending request separate from the published result. Reject obsolete replies. |
| Search operation | `shell/ports/search.rs` | Connect the feature port to runtime and host services. Use `stores/fakes/search.rs` for isolated controls. |
| Cross-feature action | `root/search.rs` | Resolve the originating window and supply hooks for actions in other features. |
| Lifetime or independent event | `shell/app.rs` and `wiring/` | Construct the store once per window. Route unsolicited runtime events through `wiring/runtime_events.rs` and its submodules. |

**Input.** The vendored decoder reads NSH keyboard events. `iptv-nav`
maps keys and press phases in a context to actions. The shell chooses the
input owner and sends semantic moves to the holder. A modal must own both
the press and the corresponding release. A hidden layer must let input
through. Keep the context menu's order in presentation, availability and
dispatch in `MenuStore`, and cross-feature hooks in `root/menu.rs`.

**Time.** Use monotonic deadlines for gestures, debounce and retries.
Use wall-clock instants for schedules and expiry. Recheck the current
deadline when a timer fires. A newer action may have replaced it. Derive
local calendar boundaries in the applicable time zone. A local day can be
shorter or longer than 24 hours.

### Windows and the window set

An NSH `Owner` identifies a scope in the view tree. The window root publishes
a typed [WindowSet](../crates/iptv-app/src/stores/window.rs). The main window
has every feature. A secondary desktop player window has its own guide,
search and player presentation over a surface in the main window. It has
no Settings, recording manager or Cast store.

During secondary construction, `WindowSet::begin_secondary` masks the
parent's set until the secondary set is ready. A lookup must never fall
through to the parent's stores. Share handles explicitly. A search in one
window must not cancel a debounce in another.

The window store test in `stores/fakes/window_tests.rs` builds the
secondary root inside the main one. Production mounts a desktop player
window beside the main window. A context the main window provides resolves
in that test but not in a real player window.

Keep `root/` entry points that check the window's role, availability or
liveness. Decide in one place what a missing store means. Remove a forwarder
only if its callers can use the owner directly without taking on those checks.
The [caller ledger](../crates/iptv-app/tests/app/architecture-data/root-caller-ledger.tsv)
records the reasons for retained entry points.

Two app roots can share a profile while each owns its runtime and player
bindings. Host stop drains registered roots under one deadline. Closing one
root must leave surviving roots' diagnostics and observations usable.
Restore suspends the diagnostic sink during the directory swap. Desktop
[overlap tests](../crates/iptv-app/tests/app/two_roots.rs) and Android
activity recreation cover different lifetimes.

### The host facade

Keep `iptv-app/src/host` at the composition root. Screens ask the facade for
facts. Native adapters own platform handles and callbacks. The browser host
supplies fetch, cooperative execution and storage. Keep platform configuration
and JNI entry points out of shared rules.

| Question | Example from Backup Settings |
| --- | --- |
| Capability | Can this host run workers, open a file or create one right now? |
| Policy | Export needs Create. With workers available, Restore can offer a pending restore even without Open. Selecting a new archive still requires Open. |
| Lifecycle | Recheck capability before opening the picker, discard a reply for a retired window and release the grant when its owner finishes. |

Use the same effective value for display and activation. For instance,
an unsupported Sports feature must stay off. On a supported host an
explicit preference, including Off, wins over the default. If the first
tap turns off an inherited On, preserve that intended value across the
wait and test persistence, peer windows and restart. Keep notification permission
separate from browsing eligibility.

**When to extract an adapter.** The desktop playlist dialog needs NSH.
Reading the selected file is a separate operation behind the
[`Documents` port](../crates/iptv-runtime/src/file_host/documents.rs).
Before extracting another crate, demonstrate a second real consumer,
replay a change to read errors and check that dialog copy remains local.
Keep platform grant handling and the last good private copy on failure.
Count binding and callback ordering costs. A smaller import list alone
does not justify a new layer.

## Runtime and ports

The shell constructs the owner with `Runtime::new(Ports)` and binds tasks,
timers and an event sink. Call `Runtime::start_services()` on the application
thread before the first store request. The owner accepts requests until
`Runtime::drain_services()`. A local future can retain `Rc` state. Work leaving
that thread carries services and the
epoch of the accepting owner. Creating a new runtime cannot redirect old
work to new settings, storage, keys or callbacks.

Use named commands and values from `iptv_runtime::model`. Keep SQL rows,
connections, staging handles and worker queues private. The platform's
opaque `DatabaseKey` enters through the credential port. Use a feature port
for new runtime work. Keep ambient runtime lookups out of views and stores.

### Sans-IO ports

- A provider builds an HTTP request and interprets a response. The network
  adapter implements connection, TLS, redirect and decompression policy.
- An import uses `Fetch` for complete responses, streams and elapsed time.
  `CatalogSink`, `GuideSink` and `ProgressSink` accept parsed rows, completed
  or discarded feeds and progress. Test these boundaries with synthetic
  inputs and local adapters.
- Execution, entropy, file access and the host clock enter through explicit
  boundaries. The native adapter provides threads, a two-worker Tokio
  executor and a bounded refresh pool. Blocking import work stays off the
  UI and network executors.

### Store lanes and shutdown

The [store service](../crates/iptv-runtime/src/store_service/mod.rs)
separates three kinds of work.

| Lane | Responsibility |
| --- | --- |
| Writer | Serialize mutations, staging and reads that must follow queued writes. |
| Reader | Serve guide, search and organization reads against committed data. |
| Analysis | Isolate heavier inspection and repair analysis from interactive reads. |

Close admission first. Retire queries and cancel outstanding imports and
link resolution. Accepted writes retain their epoch until the writer's FIFO
barrier. Dropping a reply cannot withdraw an accepted write. Drain dependent
workers in an order that allows a worker waiting on the writer to finish.
A restart gets a new epoch. Old handles stay closed.

Call `Runtime::drain_services` explicitly. The normal lane drain budget is
ten seconds, with a separate bounded wait for small-file writes. A timeout
leaves worker completion uncertain. The fallback on drop cannot guarantee
that a noncooperative worker stopped. A recording host has its own lifetime.
Explicit desktop Quit shuts it down before closing the window.

### Import, staging and publish

1. Show the stored catalog while refresh runs. Use `iptv_import::plan_startup`
   and the current guide settings to plan work. Foreground scheduling does
   not wake a sleeping device.
2. Stream channels into a private `CatalogStage` and guide programs into
   bounded `EpgStage` batches. On native hosts, use the encrypted store
   boundary for staging. Keep the last good catalog on failure.
3. Recheck the source, request and publication authority. Publish a complete
   catalog with `Store::replace_catalog_stage` or a guide with
   `Store::replace_epg` in a transaction. Readers see a committed generation.
   Discard abandoned stages and recover stale artifacts on startup.
4. Publish the accepted snapshot to the right owner. A durable commit,
   a runtime event and the frame that displays it are distinct milestones.
   A test for the last one must wait for the actual control to change.

Native SQLCipher initialization is isolated in `iptv-sqlcipher-init`.
Only successful process readiness is cached. Keys, paths and owners stay
outside that cache. Restore coordinates connections sharing the storage
directory before replacing files. See the [security model](security.md).

### Portability

The [Tizen NSH host](../hosts/tizen-nsh/README.md) builds the shell with
the runtime's native feature disabled. A cooperative executor runs lanes
in turns. Sliced publishes work on a copy while reads see the last commit.
Writes wait for the swap. The browser host persists SQLite in chunks through
IndexedDB. Blocking staged probes require workers and are unavailable there.

The [legacy Tizen bridge](../hosts/tizen/README.md) uses the `bridge`
feature of `iptv-web`. A Web Worker runs portable models with its own small
application and a guide snapshot. The NSH host consumes only the web
adapters. Keep the bridge's presentation dependencies behind that feature.

### The NSH boundary

Use the [pinned NSH checkout](development.md#nsh-pin) at `../nsh-patina`
and the revision in [nsh.rev](../nsh.rev). The app registers the native
component and platform bindings. Generated runners use
`tools/ci/package.Cargo.lock`. Windows ships the app executable directly.
The native player adapter uses NSH to implement a surface. A runtime
operation must still be usable without a renderer.

## The video layer

Keep **one persistent main player surface** under the UI. Preview, full
screen and overlays change layout only. Never hide, detach or reparent the
player view. Android destroys the video surface when the view disappears.
Shrink it to zero if necessary. Multiview adds one `tv.player` per extra
tile and keeps surface 0. Desktop PiP displays the same player through
`tv.pip` without acquiring a second stream.

[Video layout](../crates/iptv-app/src/playback/video.rs) consumes the
`tv.player` contract. Android uses Media3. The libmpv adapter serves desktops
and iPad. Rust declares the property and event names in `iptv-player-mpv`.
Kotlin mirrors them in `PlayerContract.kt`. Both sides test the
[wire fixtures](../crates/iptv-player-mpv/fixtures/). Associate asynchronous
track, format, size and timeline reports with the originating source token.
Reject stale reports after a switch, even when the same surface is reused.

### Playback selection and live history

Keep the waiting choice and admitted session separate. The previous stream
may still be playing while the next one waits for a PIN or capacity.
`root/live_tune.rs` assigns the choice and history policy.
`iptv_presentation::playback::Selection` determines the outcome and history
effect. The player applies it once.

- Ordinary live TV enters history on admission. A live game waits for the
  first Ready. Repeated Ready events must not duplicate it. Replays add no
  live entry.
- An explicit retry can earn an outstanding entry. A foreground resume
  alone cannot. Startup adoption matches the saved channel by key and
  seeds Previous without rewriting the saved choice.
- A reservation owns restoration of the displaced stream until its
  replacement takes over. Preserve the session across PIN and Sports
  verification. A multiview tile reopens against its own session.
- Start and retry use current source and access checks. Retiring a choice
  must prevent a late callback from reopening it or reviving a retired game.

## Recording, parental access and VOD

The [recording walkthrough](#keeping-a-choice-across-a-delay) covers
admission. After acceptance, jobs belong to the recording host. A viewing
unlock ending or a window closing cannot cancel a capture.

| Operation | Invariant |
| --- | --- |
| Schedule | Persist source-scoped intent without resolved stream URLs. The fullscreen channel toggle may record without a listing. Legacy repeating rules remain readable and removable. |
| Cancel or Stop | Cancel requires a Scheduled job at the write. If the scheduler claimed it first, Cancel must not signal the worker. Stop targets an active capture. |
| Play or seek | Serve retained media through a read-only capability URL with byte ranges. Number seek acknowledgements and preserve pause and surface identity. Reject stale observations. |
| Delete | Bind confirmation to its prompt and job ID. Refuse deletion of the file currently playing. |
| Recover | Retain interrupted media as partial where possible. Never overwrite an existing recording during publication. |

Recordings are private, **unencrypted** MPEG-TS files in a sibling
`-recordings` directory outside catalog swaps and OS backups. Resume metadata
is in the encrypted catalog. Portable restores exclude recording jobs and
downloaded programs and mark guides for download. Native owners share
account budgets and filesystem coordination across engine recreation.
A process lock excludes competing storage owners.

On Android, `Ports::recording_failed` reports the owning runtime’s
`RecordingFailure` category to the recorder. Android uses a foreground service and wake lock during capture. Desktop
inhibits idle sleep. The app installs no boot receiver, login item or wake
timer. iPad background capture is unsupported.

Parental policy lives in `iptv_core::parental`. Presentation owns the PIN
dialog. The native runtime stores salted verifiers, durable attempt backoff
and source-qualified blocks. Recheck membership and grants before handing
a resolved stream to a decoder. Mobile resume requires renewed shell
authorization before reopening a retained URL.

### Viewing admission: two phases, one pipeline, two callers

Starting a live stream or a Sports game (the main surface and the tiles) asks
the runtime twice, with the caller's own work between the calls. (A VOD start
only reserves a stream, through `reserve_viewing`.)

`Runtime::reserve_viewing_for` takes a `ViewingRequest` (surface, source and
channel key, live or archive, parental target) and answers
`Held` (the surface's reservation, plain data), `ParentalRequired` or
`CapacityFull`; it activates nothing and leaves no reservation on a refusal.
`Runtime::commit_viewing` takes the `Held`, the same request, the verified
grant and the channel being left. It refuses a reservation a newer start
replaced (`Superseded`) or a target that is locked again (`ParentalRequired`),
and otherwise activates the grant, retires the channel left and applies "an
unblocked channel played". It returns the proof `Committed`, which Sports'
start functions require. A refused commit leaves the reservation to the
caller to release. The runtime has no one-call form: for these starts both
phases run, in this order, every time.

The app has one pipeline over the two calls, in `root/live_tune.rs`: `guards`
(the guide's block, and the cast check for a tune), `reserve`, `commit`.
Both phases run the guards, so no caller can skip the re-check. It has two
callers. Live TV's tune and tiles call it directly. Sports' game start, on
the main surface and on a tile, goes through `Driven`
(`reserve_driven`, `commit_driven`): Sports brings its source and target,
prepares its stream between the phases and releases its own reservation. The
tune sits below Sports and names nothing in `sports_*`; the window registers
a `TuneListener` at bind for what the tune must tell Sports. An architecture
test asserts the empty list.

On-demand detail, playback and progress requests carry source incarnation
and content identity. Resolve temporary provider links again on retry.
Reject late results for a recreated source. Keep catalog checkpoints,
Continue Watching and provider reporting on their own schedules.

## Shared live inputs

Watching and recording can share direct MPEG-TS or an unencrypted MPEG-TS
HLS media playlist. One ingestor fetches the upstream stream and serves
independent readers.

```text
provider → policy relay → ingestor → bounded TS buffer → loopback → native player
                                                     └→ capture → private spool
```

For HTTP playback, the relay owns redirects, HLS and DASH subresources and
origin-scoped credentials. Adaptive master playlists, encrypted HLS, fMP4,
DASH and external renditions use native selection over an owned passthrough.
Recording those transports needs a separately permitted connection. Retire
a failed probe before opening fallback. Avoid speculative probing during
handoff from an unowned non-HTTP transport. A local recording consumes no
provider connection.

### Ownership and admission

Match the source incarnation, channel, source configuration, resolved URL,
headers and transport trust policy. Recheck after the surface gate and before
publication. Rotating credentials can legitimately prevent reuse. Never
weaken matching to make a connection fit.

Register the incoming ID against the original account before I/O. Count it
once across preparation, viewing and capture until upstream closure is
acknowledged. Unknown account associations share a conservative budget.
An idle playlist consumes none. Closing owners reject new readers.
Replacement I/O waits for required retirement. Rejected selections leave
existing preparations intact.

Changing channels releases the viewer's claim. An active capture keeps its
reader and lease, even through UI teardown. Returning to the same channel
can reuse that owner. A suspended player whose local capability expired
uses normal retry. Starting or stopping capture must leave the player source,
load token, view placement and surface unchanged.

### Bounded media behavior

| Boundary | Behavior |
| --- | --- |
| Packet and buffer | Align to 188-byte TS packets. Retain 4 MiB. Pause ingestion at 2 MiB unread for the most advanced reader. A reader that falls behind receives an explicit gap. |
| HLS start | Viewing starts two segments behind the newest where possible. Independent capture starts at the newest. Reload after one target duration with new segments and half a duration without, measured from load start. |
| Segment | Bound a segment to 32 MiB. Drain the response into a bounded queue. Shared readers can receive complete packets before validation ends. Drop remaining queued packets on failure. Independent capture writes whole segments. |
| Late capture | Start at the current cursor with up to 512 KiB of pre-roll from a PAT start received within two seconds. Preserve packet order and section continuations. A PAT alone cannot establish readiness. |
| Liveness | Send a null TS packet every five seconds while a player waits. The native read timeout is 15 seconds. The ingestor allows one target duration plus 30 seconds for a stall. |
| Recovery | After validated media, retry transient failure for up to 30 seconds after the last media, respecting the HLS publication allowance. Skip a torn segment already delivered. Discard torn trailing packets before progressive reconnect. A failed first segment or completed playlist ends the input. |
| Fallback | One oversized first segment or two validation failures trigger native transport for 30 minutes. Key by source incarnation and channel. Clear strikes on successful validation or changed configuration. Network failures do not count. Bound this history to 256 streams. |

On early termination or a gap, finalize complete captured packets as Partial,
or Failed if no media survived. A shared capture must not silently acquire
the viewer's only connection. Test with generated media and local connection
counters. Verify peak connections during replacement, cancellation, fallback,
slow readers, suspended viewing and UI retirement.

## Casting and playback transport

The shared play bar controls local and remote playback. Explicit Play and
Pause are idempotent. Only Toggle inverts state. Carry destination identity
separately from its display name. Before returning locally, wait for remote
relay retirement. A newer Stop cancels the reopen.

- **Apple AirPlay.** The runtime owns authorization, claim and relay.
  The native port uses a main-thread mailbox and weak registrations.
  Keep the remote player mounted independently of the bar. Check callback
  generations after replacement. Receiver approval belongs to system UI.
- **Google Cast.** Re-resolve the selected receiver identity during
  discovery. Correlate broadcast replies by request ID. `Session::stop`
  retires owned media and keeps the receiver app for replacement.
  `Session::end` also closes the receiver app when idle. A sender that
  launched it can close a failed, never-started load directly. An attached
  sender cannot assume an unresponsive receiver is idle.
- **Handheld Android.** Discovery holds a multicast lock. Acquire a
  foreground lease on the selected LAN interface before relay submission.
  Keep it during screen lock. Loss of the network or address closes the
  relay and requires a fresh selection. Keystore protects pairing records.
  The Android TV host does not register this sender.

## Lessons from the refactoring

### Share decisions and operations at different boundaries

[Schedule eligibility in #980](https://github.com/teng-lin/patina-iptv/pull/980)
replaced 12 raw playback block reads across 11 functions. The menu still
needs the underlying reason to edit a block. The same input serves two
purposes. Preserve that distinction when writing an architecture check.

[Settings relock in #969](https://github.com/teng-lin/patina-iptv/pull/969)
needed one grant rule at four write sites. Removing three checks would
let a grant expire between the prompt and a later mutation. Similarly,
[Sports recording in #1009](https://github.com/teng-lin/patina-iptv/pull/1009)
uses one schedule snapshot per lookup and a fresh lookup after approval.

[Startup resume in #983](https://github.com/teng-lin/patina-iptv/pull/983)
exposed a missing guard. A deferred resume could cover Add Playlist when
a late source became ready. Trace every entry point, including unsolicited
events. A shared operation must include admission as well as the effect.

### Delegate the decision, including its inputs

In the Cast experiment, two callers passed the same remote and busy flags
to a pure function. Adding a connecting state still required both callers
to change. An early replay grew from four production files to five.
[CastStore](../crates/iptv-app/src/stores/cast.rs) can read its own
signals and invoke the presentation rule. A playback capability delegates
to the store. A silent caller asks for a decision. A caller required to
explain refusal should be able to perform that complete operation once.

Injecting one callback per fact preserves the same dependency behind new
names. A universal workflow dispatcher would also hide which owner checks
the grant, publishes a result or restores playback.

### A smaller call count can hide a new obligation

The Chrome experiment used scanner revision `a1c923a41`. Both candidates
removed the same public functions. The broader one required a Player bind
after construction. Forgetting it silently disabled actions.

| Static measure | Baseline | Capture in views | Also bind on Player |
| --- | ---: | ---: | ---: |
| Playback calls into Chrome | 66 | 49 | 36 |
| Playback calls into all root features | 606 | 589 | 575 |
| App store and root edges including wiring | 1,876 | 1,872 | 1,862 |
| Chrome public functions / forwarders | 28 / 23 | 27 / 22 | 27 / 22 |
| Required post-construction steps added | 0 | 0 | 1 |

[#978](https://github.com/teng-lin/patina-iptv/pull/978) shipped the
view change. Keep mode decisions with Chrome. Video geometry, control
visibility and watch credit can diverge. Playback owns sampling lifetime.

### Trace rollback as carefully as startup

[Sports recovery in #994](https://github.com/teng-lin/patina-iptv/pull/994)
gave stage release and prior-session checks named owners. Sports still
chose whether to park or restore the old session.
[#1007](https://github.com/teng-lin/patina-iptv/pull/1007) corrected the
case where cancellation displaced a stream that was still connecting.
Test both a playing and a connecting predecessor. Include a newer user
choice between cancellation and restoration.

### Recurring failure patterns

| Architectural weakness | Failure to look for | How to check |
| --- | --- | --- |
| Duplicated business decisions | Entry points disagree about the same request. | Replay the same facts through each entry point. Compare the decision separately from local feedback. |
| Implicit protocols | One caller omits or repeats a required step. | Trace every success and failure path. Count effects such as notices, writes and releases. |
| Missing identity preservation | A gesture or pending write affects replacement content. | Start on A, recycle its row or replace its source with B, then finish. Check that B is untouched. |
| Incorrect ownership | A late result overwrites newer state. | Start A, commit B, deliver A last and verify B remains current. |
| Temporal coupling | Advancing the clock changes which action completes. | Hold a lookup across expiry. Exercise just before, exactly at and just after the deadline. |
| Business rules embedded in the UI | A policy change requires a mounted screen to test. | Supply explicit data and time to the owner. Keep a separate test of the actual screen and subscription. |
| Incomplete lifecycle handling | Canceled work still publishes an effect. | Cancel before and after acceptance. Verify which effects must stop and which accepted writes must drain. |

### Standing decisions

These answer proposals that keep returning. Reopen one only with new
evidence of the kind it cites.

- **Coupling counts are report-only** (project owner, 2026-12-04). No
  merge waits on the direction of a count in the coupling report or the
  inventories. Two limits do block: the trees whose count must stay at
  zero ([limits](../crates/iptv-app/tests/app/architecture/limits.rs)) and
  the public function budget for converted stores
  ([stores](../crates/iptv-app/tests/app/architecture/stores.rs)). A
  consolidated decision is different:
  [decision checks](../crates/iptv-app/tests/app/architecture/decisions.rs)
  fail when a caller rebuilds a rule its owner now answers, such as a raw
  `channel_block` read. Add one for each decision you consolidate.
- **Explicit handles for playback controllers stop at three** (project
  owner, 2026-12-05). Media and pacing take the native stream, and the
  picker holds its window's stores
  ([#652](https://github.com/teng-lin/patina-iptv/pull/652)). Seek, browse
  and keys keep their lookups. Converting all of them
  ([#651](https://github.com/teng-lin/patina-iptv/pull/651)) removed no
  dependency and added nine public `root/` functions and 654 lines. Callers
  hold only their window, so 37 of 53 call sites needed a named operation.
  `root/` is the window boundary. A secondary window omits some stores.
- **The context menu stays a hub** (project owner, 2026-12-05). Letting
  Recordings and Favorites register their own items added 185 shipped
  lines and removed no recorded dependency
  ([#654](https://github.com/teng-lin/patina-iptv/pull/654)).
- **Some coupling stays by design** (reviews, 2026-12-15). Shared data
  subscriptions fan out to many readers, and removing the reads removes
  live updates. Rechecks after a wait stay, as in #969 above. The play
  bar, panels and live tune stay tied to Sports through hooks and the
  tune protocol. Sports answers change during one playback, so a fact
  copied into the player would go stale.
- **Layers below the coordinating code stay modules of `iptv-app`**
  (project owner, 2026-12-16). `host/`, `kit/` and `stores/` are kept
  apart by cutting upward references and by the zero-checks in
  [the architecture checks](../crates/iptv-app/tests/app/architecture/),
  not by extracting crates. A trial moved `host/` into its own crate
  ([#1057](https://github.com/teng-lin/patina-iptv/pull/1057), closed
  unmerged). It compiled and passed the focused host tests, but it removed
  no dependency, because `host/` already had no production reference up
  into the app and two checks enforced that. The compiler would have
  enforced the same rule, at the cost of 366 items made `pub` (which
  loses dead-code detection), a `test-helpers` feature because `cfg(test)`
  does not cross crates, NSH macros that must sit at a crate root, CI path
  filters and path-keyed inventories that stop covering the moved files.
  On 2026-12-16, with the open cuts applied, `kit/` still named `wiring/`
  on 20 lines ([#1052](https://github.com/teng-lin/patina-iptv/pull/1052))
  and `stores/` kept one upward reference, `stores/window.rs:7`
  ([#1049](https://github.com/teng-lin/patina-iptv/pull/1049)), so neither
  could move. Revisit only for a measured edit-loop cost or another host
  that reuses the code.

## Refactoring scorecard

Start with one product question and the entry points that answer it.
Record the base and candidate revisions. Keep the five measures separate.
An authorization regression rules out adoption regardless of the call count.

| Measure | How to count | What improvement looks like |
|---|---|---|
| **Change propagation** | Replay the same small policy change on both revisions. Count production files touched, the subset outside the owner, and independent predicates edited. Include wiring in the total. List test and generated files separately. | A rule change stays with its owner. A caller-specific change still stays with that caller. |
| **Caller obligations** | For each entry point list the facts it must assemble, calls it must order and effects it must pair. Include setup, cancellation and teardown. Report the longest list and how many callers repeat each sequence. | Fewer callers must know the sequence. One operation handles required effects and failure paths. |
| **Decision ownership** | Name the business question. Count independent implementations that can produce different answers for the same inputs. Record required enforcement sites separately. | One authoritative rule per meaning. Every writer and delayed continuation still checks the facts it owns. |
| **Boundary correctness** | Define cases before editing. Report passed, failed and unverified cases out of all planned cases, separately for each platform and test level. | All required cases pass. Replacement, denial, expiry and cancellation leave no unintended effect. |
| **Independent testability** | Count distinct eligible rules exercised directly without NSH over all eligible rules identified. Also report deliberate rule changes caught by the intended tests over changes tried. | More policy failures can be reproduced without starting a window. Integration checks still cover the real caller. |

### How to run a matched comparison

1. Specify the expected outcome and the failure cases before editing.
   For an existing defect, make the same test fail on the base and pass
   on the candidate.
2. Replay the same small policy change on both designs. Verify its effect.
   Change a local detail such as the PiP explanation as a control. It
   should stay local. Remove both temporary edits.
   Someone other than the implementer chooses both changes before coding.
3. Test the actual owner without a window where possible. Deliberately
   change its answer to confirm the intended test fails. Exercise the
   real subscription and action through a separate integration test.
4. Count each eligible rule once, including those without direct tests.
   A rule is eligible if explicit inputs suffice without a live window
   or native resource. List disputed cases separately. Keep UI routing
   and device behavior in their own test columns.
5. Count new public APIs, mirrored state, wiring, repeated I/O and setup or
   teardown obligations. **Adopt** when the named measure improves, required
   behavior holds and the cost is justified. **Hold** when evidence is
   missing. **Narrow or discard** a design that adds competing authority,
   loses a check or introduces fragile ordering.

### Reading a coupling report

Use the same scanner revision and scope on both trees. Inspect the target
and every caller, including imports and relative paths. Classify each
changed dependency by what the caller must know.

| Review priority | Look for | Decision |
| --- | --- | --- |
| First | Raw facts used to decide another owner's rule, ordered call sequences, lateral feature calls | Trace the consequence of a missing step or changed input. Distinguish a rendering read from a business decision. |
| Overhead | Ambient lookup, forwarding, duplicated variants | Remove only if the caller inherits no new role, lifetime or sequencing check. |
| Delegation | Named decisions and complete commands | Verify the owner collects the inputs and enforces admission. |
| Assembly | Construction wiring and type imports | Include them in the cost. Look for new cycles and required setup steps. |

At the historical `ecc593e6c` → `7dc0c3f4f` checkpoint, the team revisited
the same 51 groups. These are overlapping review findings. They do not
measure the number of defects prevented or today's remaining backlog.

| Original group | Eliminated | Reduced | Unchanged | Worse |
| --- | ---: | ---: | ---: | ---: |
| Decisions made across owners | 4 | 2 | 11 | 0 |
| Calls between root features | 0 | 5 | 29 | 0 |
| Total | 4 | 7 | 40 | 0 |

The same comparison recorded 1,876 → 1,857 operation edges and 1,519 →
1,498 boundary crossings. The more useful result was **which obligations
disappeared**. A stable command with many callers may be inexpensive.
A duplicated guard with two callers can affect what the viewer sees.

After a batch, repeat the comparison on one integrated commit. At release,
show the median and worst consumer-file counts over the same policy changes.
List new groups separately. Report production defects, reproduced test
flakes, inspection risks and runner delays separately. If the scanner
changes, rerun both revisions or establish a new baseline.

### Review record

Use the applicable lines in the existing PR. Mark missing evidence
unverified and give the reason.

```text
Decision and owner
Base and candidate commits, scope and entry points
Policy replay and local control
Production files / consumer files / predicates edited, before → after
Longest caller sequence and repeated steps, before → after
Independent implementations and retained enforcement sites
Boundary cases passed / failed / unverified, by test level and platform
Eligible rules tested without NSH / identified, mutations caught / attempted
Costs, remaining risks, evidence links and follow-up owner
Disposition and rationale
```

## How the boundaries are checked

| Question | Evidence |
| --- | --- |
| Are dependencies legal on every target? | [Layer tests](../tools/ci/test-layers.py), portable wasm builds and the runtime build without default native services. |
| Can runtime or storage leak into UI contracts? | [Runtime architecture tests](../crates/iptv-runtime/tests/it/architecture.rs), [shell boundary tests](../crates/iptv-runtime/tests/it/shell_boundary.rs) and compile-checked command values. |
| Did a decision escape its owner? | App architecture tests restrict raw `channel_block` reads to menu editing and Cast restriction assembly to `CastStore::restriction_now`. Positive controls allow legitimate editing and delegated calls. |
| Did a change add new responsibilities? | Inspect the [coupling report](../tools/ci/coupling-report.py), [architecture inventories](../crates/iptv-app/tests/app/architecture-data/README.md) and actual callers. |
| Does the operation work across delays? | Follow the [test stability guide](test-stability.md) for new and related tests. Verify the intended transition and actual delay hits. Use [device checks](testing.md) for native behavior. |

Run from the repository root on a checkout containing the relevant checks.

```sh
python3 tools/ci/test-layers.py
python3 tools/ci/coupling-report.py --base HEAD^ --head HEAD
python3 tools/ci/check-plan.py architecture
```

Source checks recognize names and call shapes. Add a limit only after
showing that it rejects the historical mistake and permits a legitimate
alternative. Review generated inventory changes before accepting them.
A green source check cannot prove a grant was valid when a write committed.

### Where the code departs from the rules

- Guide, playback and shell still have counted view lookups and direct
  runtime paths. Prefer an existing port when changing the operation.
  Avoid moving a lookup to a caller just to reduce a count.
- Some shell modules combine construction and drawing. Cross-feature
  imports are tracked in the app inventories. Preserve window role and
  liveness checks when simplifying these paths.
- The browser bridge shares a crate with the web adapters. The browser
  host's `host/web/store.rs` handles storage directly. The terminal host
  seeds synthetic data. These are explicit composition boundaries.
- Browser language lookup can load a package file on first use. Message
  keys also admit untyped strings. Keep translation out of business
  decisions and avoid widening either exception.

## Internal service contract v1

**Stable internal contract.** This version governs application semantics
independently of the package version. The UI and an independent native
consumer use it. It makes no binary ABI, external SDK or wire-format promise.

### Public boundary and ownership

The methods below, the portable values and errors in
`iptv_library::inspection` and `iptv_library::guide_repair`, and the runtime
inspection request and control types form the supported boundary.
`InspectionControl`, `ProbeRequest`, `ProbeTarget` and `ProbeLease` are
available through `iptv_runtime::model`. Their `iptv_runtime::inspection`
paths remain supported. Keep construction, thread ownership and retirement
as described in [Runtime and ports](#runtime-and-ports).

An independent consumer can use these services without NSH, a player or
a daemon. A type alias or inferred result cannot expose a storage record.
Other public helpers remain experimental.

### Queries and EPG inspection

| Runtime method | Result and meaning |
|---|---|
| `inspect_channel` | One source-scoped channel or a typed missing/access/storage outcome |
| `query_channels` | Bounded semantic page matching explicit source scope and text/visibility filters |
| `query_programs` | Bounded program page in a supplied UTC interval, optionally for one channel |
| `epg_audit` | Coverage/diagnosis over an explicit interval. Schedule coverage never proves broadcast identity |
| `epg_candidates` | Configured-feed alternatives and matching evidence without mutating automatic choices |
| `probe_feed` | Bounded inspection of a configured or supplied feed into disposable private staging |
| `probe_candidates` | A bounded page from the exact staged channel index |
| `probe_schedule` | Bounded program samples from the exact retained snapshot for a candidate |

Requests select one source, selected sources, or all enabled sources explicitly.
There is no implicit shown-source fallback. Reading another source changes no
shown schedule, browsing focus, playback session or player surface. Disabled
explicit sources fail distinctly. All-enabled scopes omit disabled sources.
Hidden content is a visibility preference. Blocked content follows runtime
access policy and cannot be reached by bypassing search with a known ID.
Native PIN/unlock behavior is implemented by the parental service. Direct-ID
playback queries enforce its current policy and source membership. Grants are
revoked on lock and owner retirement. The administrative parental API remains
experimental outside this versioned query/repair contract.

Channel identity is `(SourceId, ContentId)` within its current catalog context.
Names, list positions and physical row IDs are not identities. Source deletion,
recreation and restore invalidate retained authority. IDs alone do not promise
continuity across those events. Source/feed incarnations distinguish reused
numeric IDs. Program references preserve channel/feed provenance, source
incarnation, evidence revision and observed interval. Provider event IDs are
optional and scoped evidence rather than global identity.

Supplied-link candidates are scoped to the exact `ProbeEvidence` whose feed is
`None`. Their candidate feed field is a probe-local placeholder, with no
durability or allocation authority. Keep it paired with that evidence for
samples and use `Target::Staged` for repair, never `Target::Configured`.
Atomic apply allocates any new durable feed identity.

All timestamps use Unix seconds. Query intervals are half-open `[from, to)` in
UTC. A program ending exactly at `from`, or starting exactly at `to`, is out.
Parse supplied XMLTV offsets and apply configured shifts once. Display timezone
changes cannot move stored instants. A shifted edition is distinct from a
feed-wide timing problem. Missing/contradictory evidence is reported.

Catalog ordering is deterministic by semantic identity. Program continuation
also includes its semantic time key. Cursors bind owner, scope, filter, ordering
and relevant semantic evidence. Unchanged physical reimport preserves valid
continuation. Unsafe input/data changes return `StaleCursor`. Staged continuation
is bound to the exact evidence and filter. Immutable repair-preview offsets are
positions within one fixed, digest-bound plan, not physical catalog row IDs.

An empty successful page is different from an unreadable store, missing/disabled
source, blocked channel, invalid request, stale evidence or owner retirement.
Domain errors contain no raw SQL, response body, credential or secret-bearing
location. Error classification is part of compatibility, not just formatting.

### Bounds and cancellation

| Work | Limit |
|---|---|
| Query page / preview page | 200 returned items per page |
| Query text | 256 UTF-8 bytes |
| Explicit query source set | 64 sources |
| Program/audit window | Positive interval, at most 31 days |
| Query deadline | At most 3 seconds end to end, including admission/queue time |
| Probe request | At most 60 seconds, 3 redirects, 32 MiB input, 256 MiB expanded |
| Probe XML | Finite record/text/nesting and item limits. External entities disabled |
| Staging | At most 512 MiB aggregate, including reserved work and indexes |
| Evidence / uncommitted plan lifetime | At most 24 hours. Plans cannot outlive prerequisite stages |
| Repair matching metadata | At most 100k playlist rows and 100k listed guide rows. 64 MiB checked playlist matching text and 64 MiB listed guide-index text |
| Repair batch | At most 500 explicit mappings and 64 feed changes/additions |
| Live preview / transient operation state | At most 32 previews, 200k total preview items and 128 operation/admitted-command identities per owner |
| Legacy feed-identity history bootstrap | At most 4096 eligible receipts, 32 MiB total and 8 MiB per receipt. Refuse unsafe allocation before mutation |
| Undo eligibility | Seven days after durable commit, subject to affected-row preconditions |

Callers may request a shorter budget through `InspectionControl`. Queueing,
network reads, XML parsing, SQL analysis and result publication observe finite
budgets and owner/cancellation state. Heavy analysis runs separately from guide
page reads. Canceling or dropping one operation must not cancel sibling work
merely because a caller shares a cancellation control. Ordinary completion
must not cancel the caller's token. Expired/canceled work releases its worker,
snapshot and temporary-artifact resources.

A deadline is not a rollback acknowledgement for a committed mutation. Reads
and previews can fail without effects. Apply/undo have a durable commit boundary.
Check cancellation/deadline before mutation, then preserve/report committed
results or reconcile through the same commit/operation identity after a lost
reply. `Error::CompletionUnknown { operation }` identifies such an uncertain effect.
A caller must not create a new repair to retry an uncertain old effect.
Recovery returns the durable receipt and leaves effective state pending when
post-commit publication was never observed. It does not replay the mutation or
promise background work after the caller/owner disappeared. In that case,
request a normal guide refresh (Guide sources → Update the guide now in the UI,
or the host's normal refresh path), then verify again. Durable undo remains
available subject to its affected-row preconditions and retention window.

### Repair lifecycle and completion

| Runtime method | Result and meaning |
|---|---|
| `preview_guide_repair` | Immutable plan, digest, before/after mappings/configuration, protected choices, indirect effects and expiry |
| `guide_repair_plan` | Bounded mapping/indirect-effect pages for that same plan and digest |
| `release_guide_repair_plan` | Release an abandoned uncommitted preview without changing stored choices |
| `apply_guide_repair` | Atomic durable configuration/mapping commit, effective-state outcome and verification operation |
| `undo_guide_repair` | Conditional inverse commit or a typed conflict/expiry result |
| `verify_guide_repair` | Observed bindings/coverage tied to examined, expected and current revisions |
| `guide_repair_operation` | Current transient status or reconstruction from durable commit state after restart |
| `recent_guide_repairs` | Bounded source-scoped discovery of persisted commits/inverses after restart. At most 50 |
| `cancel_guide_repair_operation` | Stop remaining transient work. Committed choices remain committed |

Each plan concerns one source and one explicit independently reviewable batch.
Cross-source work uses separate explicit batches. A purportedly atomic plan
never silently applies a subset. Manual choices and intentional no-guide are
protected by default. Overriding them requires explicit opt-in for those rows.
Preview shows added feeds, settings/order changes and indirect automatic-match
effects, including effects outside the mapped batch. Incomplete impact evidence
is labeled. It is not represented as a complete preview. Indirect effects use
actual retained before-bindings. `availability_unknown` distinguishes an
unproven after-binding from a known absence. Channel metadata alone cannot
prove the fallback chain has retained programs.

A staged target carries exact staged evidence, not a guessed future feed ID.
Apply pins/validates its stage, allocates any new feed IDs in the writer
transaction, then commits feed configuration, mappings and inverse together.
New feeds enter at lowest precedence unless an explicit reviewed ordering
change says otherwise. Allocation preserves numeric identities still reserved
by manual choices and eligible inverses, including feeds removed in the same
batch. Exhaustion changes nothing. Any affected-row/evidence failure changes
nothing.

No-op refresh and unrelated edits alone cannot invalidate apply or undo.
Apply checks relevant before-values/evidence inside the transaction. Undo
compares all affected committed after-values. Unrelated edits survive. Removing
an added feed conflicts if another explicit choice now uses it. An undo conflict
changes no subset. Undo restores configuration and schedules refresh as needed. It cannot promise resurrection of replaced cached program bytes.

Completion distinguishes durable configuration/mapping, installed effective
bindings, available programs, pending verification and verified coverage.
A saved choice can require refresh. Cache/refresh failure preserves the saved
choice and reports the incomplete effective outcome. Old import/cache/verification
work cannot overwrite a newer commit or certify a revision it never examined.
Durable commit revisions remain exact after later edits. Undo direction is
also fenced even when a no-op inverse retains the same numeric revisions.
An old verification cannot replace a later undo or cancellation observation.
Status recovery checks the durable journal before reusing transient state.
Verification exposes
`evidence_revision` and `current_evidence_revision` in addition to configuration
and mapping revisions. A later program or binding refresh with identical
configuration cannot certify an observation from an earlier snapshot.

Automatic matching, including an observed absence, requires evidence of a
complete projection from the current matching metadata and feed configuration.
A cached one-channel rebind cannot establish that proof for the other channels.
Older caches without complete projection evidence remain readable. Verification
stays pending until a normal complete guide import supplies current evidence.
An explicit no-guide choice records intent.

Ordinary restart retains committed choices and eligible inverses, reconstructs
operation observations and expires uncommitted previews. Restore invalidates
old undo authority, cursors, previews and active work, then recomputes current
coverage. Probe caches are disposable, encrypted with a random secret for their
owning epoch, excluded from catalog backups, and removed/invalidated when the
owner retires or stale crash artifacts are found.

### Capability and compatibility policy

`Runtime::foundation_capabilities()` describes this interface. It
distinguishes implemented, unsupported on this host, provider unverified
and unimplemented operations. Staged probes require workers. M3U and
Xtream catch-up depend on provider behavior. Do not infer credentials,
owner readiness or provider availability from a capability flag.

The stable surface covers queries, EPG inspection, repair and operation
status. Native playback, recording, VOD, parental administration and Sports
reminders have separate app APIs. For instance, `reminders` can report
`NotImplemented` here while the Sports app schedules a reminder. Local
timeshift, external transports, grants and reconnect receipts are outside v1.

Breaking signatures or behavioral semantics require a recorded contract
revision, migration/release notes and coordinated consumer updates. Deprecate
or forward old entry points where practical. Enum variants, public struct fields
and required trait methods are not automatically nonbreaking Rust changes.
Error meanings, identity lifetime, ordering, bounds, cursor invalidation,
completion, cancellation and publication guarantees also require review.

Compatibility gates include UI and independent headless consumers,
architecture/signature checks, portable builds, full repository checks,
contention/scale budgets and affected host/device tests. Keep these gates
and the explicit platform/provider limits when extending v1. A missing, skipped
or narrow test cannot establish a broader capability.

### Operational queue diagnostics (experimental)

`Runtime::store_queue_stats()` returns an in-memory snapshot for the writer,
reader and analysis lanes without opening SQLite or starting a worker. Each
`StoreQueueStats` contains only its fixed lane name, pending count, oldest
pending age, longest observed queue wait and skipped-read count. Ages exclude
running work. Completed jobs retain no timestamp entries. These instantaneous
observations are not an atomic snapshot across all three lanes and are outside
the stable query/repair v1 contract.

A dropped reply future cancels a queued reader or analysis job before it opens
or queries SQLite. A running read is still governed by its operation's existing
cancellation checks. Dropping a writer reply does not retract an accepted write.
The writer preserves FIFO order and [shutdown barriers](#store-lanes-and-shutdown).
Settings-file writes coalesce superseded snapshots separately. Diagnostics
contain no paths, queries or provider data and send no telemetry.
