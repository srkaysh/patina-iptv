# Test Stability Guide

Read this guide before writing, modifying, or debugging tests in Patina IPTV.

Check two properties independently. **Reliability** means a correct result
still passes under valid changes in timing and ordering. **Defect detection**
means the test fails when the behavior it promises to check is broken.
A test can pass every CI run while reading stale state or missing a late event.

---

## Core Rules

1. **Wait on the exact interactive target and its state, not its container or text child.**
   - `press`, `long_press`, `drag`, and `drag_and_hold` wait for their target (and enabled state for presses) on a paused clock before dispatching once; use `press_now` for negative assertions or optional-control probes.
   - For assertions, mounting a container (`id:vod-screen`, `id:guide-groups`, `id:menu-panel`) does not mean its async SQLite/EPG data has populated, and disabled/busy state lives on the control (`role:menuitem[Open in new window]`, `id:play-bar-cast`), not an inner `text:` child.
   - Upstream NSH `settle()` returns in `<1 ms` once the NSH engine is idle and does **not** wait for Patina's background Tokio, SQLite, player, or host workers.
2. **Wait on non-UI state with `Headless::wait_outside`, never `wait_until(..., |_| ...)`.**
   - `wait_until` only re-evaluates when the UI emits a batch; polling fakes, stores, or native hosts with an unused `Screen` hangs on an idle screen.
3. **Start tests with `Headless::start_controlled(config)` so app time moves only when the test asks.**
   - `start_controlled` installs a manual clock (if none was set) and pauses it immediately. All waits (`wait_for`, `wait_for_within`, `wait_for_gone`, `wait_until`, `wait_outside`, `wait_for_dialog`) wait in real time and leave app time fixed, so unrelated app timers (400 ms long-press, 3–5 s play bar, 4.8 s rate-match dwell) never expire mid-scenario.
   - Advance known app timers or animations explicitly with `run_for(duration)` (or `fast_forward(duration)`). `app.wait(t)` only passes real time on a controlled clock.
   - When the awaited work itself sleeps on app time (such as an import's progress loop), use `run_until` or `wait_for_import`.
   - Sockets, SQLite, and Tokio timers still run on real time: wait for their results with `wait_for` or `wait_outside`, never by advancing app time.

   | To wait for | Use |
   | --- | --- |
   | Something on screen | `wait_for`, `wait_for_within`, `wait_for_gone`, `wait_until` |
   | Something outside the screen | `wait_outside` |
   | App time to pass | `run_for`, `run_until` (or `wait_for_import` for imports) |
   | A wall-clock moment (a cutoff, a kick-off) | `fast_forward_to(at_unix_ms)` to reach it; `run_until_past(at_unix_ms, what, done)` when an app timer set for it must run |

   Never work out that jump by hand from `clock().unix_ms()` (`left_ms as u64`):
   the clock counts fractions of a millisecond, so truncating lands short, and
   a timer armed for the moment can come due a fraction after it. The kit
   rounds up and says in its doc comments what it promises; an architecture
   check rejects `.unix_ms()` reads in the scenario tests.
4. **Never wait on controls or text already mounted before the action.**
   - Wait for the previous overlay/spinner/toast to disappear (`wait_for_gone`), or for a unique post-transition identity, text, or count.
   - Beware permanent wrapper IDs (e.g. `id:parental-layer` stays mounted while its visibility toggles; wait for `id:parental-layer >> text:Enter parental PIN` or `id:parental-card` to leave instead).
   - When a keyboard scenario verifies that a specific field scrolls into view, advance toward that control with a bounded number of key presses and stop on its visible focus state. Assert exact navigation order in scenarios that explicitly test that order.
5. **Use level-triggered latches over fixed sleeps, timed holds, or edge-triggered notifies.**
   - Make wait predicates safe to evaluate repeatedly. A poll that consumes
     a one-shot reply with `try_recv()` can succeed once and fail on the
     final recheck. Retain the result and poll its recorded state.
   - Prefer `iptv_app::hold_writer()` (`TestGate`) over `occupy_writer(Duration)`.
   - Prefer `tokio::sync::watch::channel(false)` over `tokio::sync::Notify::notify_waiters()` (which loses wakeups if the receiver is mid-`.await` or between `select!` blocks).
   - Never use `app.idle(300ms)` or `std::thread::sleep` to wait for async teardown, window close, or playback stop; wait on the actual post-condition (`!player_has_source(n)`, `wait_for_gone`, window visibility).
6. **Use `screen().matches(...)` for selectors and `shows(...)` only for exact whole text.**
   - `Headless::shows` and `Screen::shows` compare plain text for exact equality; passing a selector (`id:…`, `text:…`, `role:…`, `label:…`, `view:…`) or a substring always returns `false`, making `!app.shows(...)` vacuous.
   - Use `app.screen().matches(selector).unwrap()` for selectors and regex substring checks (`text:/…/`).
7. **Verify boundary-delay fixes fail-before and pass-after.**
   - Never mask races with retries, `#[ignore]`, or blind timeout bumps (`#496`).
   - When fixing a flake reproducible via `IPTV_TEST_BOUNDARY_DELAY_MS`, confirm it fails before the fix and passes after under the same delay and operation selector.
   - When fixing any flake, grep for structural twins in the same and neighboring test files.

---

## Assessing existing tests

For each PR, review new and modified tests alongside existing tests that
exercise the same operation, fixture or helper. Use all 11
[recurring categories](#recurring-flake-categories) as a checklist. Record
which apply and explain any important coverage gaps. For a suite-wide review,
use the [audit inventory and reporting format](test-stability-audit.md).

1. **Trace the assertion back to the action.** Identify what must have
   changed, who publishes it and which observation proves it. Try the wait
   against the state before the action. If it can already succeed, require
   the new identity, revision, result or acknowledgement. Check negative
   assertions after the event had a chance to arrive.
2. **Control the suspected race.** Seed the starting time and time zone
   where relevant. Exercise both sides of minute, hour, midnight, program
   expiry and daylight-saving boundaries, including equality at expiry.
   For a held gesture, refresh or scroll until the target moves or its cell
   is reused. Verify the original action is canceled, then verify that a
   fresh gesture dispatches exactly once. Keep a control where the same
   identity should survive.
3. **Record what ran.** Capture the revision, platform, exact test names,
   fixture, trigger and outcome. Verify the filter selected the intended
   tests, including nested modules. For [boundary delays](#boundary-delay-testing),
   record operation, delay, seed if used and actual hits on each revision.
   Zero hits leave that boundary untested. For a scheduler race, record
   the order forced by the test gates instead.
4. **Verify the fix.** Match the trigger and controls on both revisions.
   Use the expected outcomes below. Include the category, evidence and
   remaining platform gaps in the PR. A passing retry alone leaves the
   cause unresolved.

### Prove the assertion can fail

For a new regression test, run it against the broken behavior and the fix.
For a suspected weak assertion, use a temporary, deterministic fault in a
synthetic fixture or fake. Verify the fault reached the observation point
and inspect the failure reason. A timeout in unrelated setup proves nothing
about the assertion. Remove the temporary fault and rerun the clean control.

| Probe | Original test | Corrected test |
| --- | --- | --- |
| Ordinary correct behavior | Pass | Pass |
| Flake repair with correct behavior and forced ordering | Fail | Pass |
| False-pass repair with the same deliberately broken behavior | Pass | Fail for the intended reason |

Choose a probe that exercises the suspected gap. A pure unit test usually
needs only a contrasting input with a known result. For asynchronous tests,
identify the event that makes the assertion meaningful.

| Risk seen in the audit | What to verify |
| --- | --- |
| A PIN prompt closes while verification is still pending | Hold the reply, then release it. Observe the result for that request and the intended destination. Repeat with a retired request and verify its reply has no effect. |
| A forbidden tune arrives after a quiet interval | Hold the worker past the old wait. Release it and observe dispatch or cancellation before checking the count. A permitted gesture must still tune exactly once. |
| A guide cell still contains the previous program | Seed fixture and reader clocks consistently. Cross the hour and check the current airing identity in the header. Leave the old cell visible as a control. |
| A monitor starts and stops before its worker runs | Hold the worker before its first sample. Require acknowledgement of the sample before measuring or stopping. |
| A failed read looks like an empty result | Require a successful read of required data before asserting absence. Exercise unreadable and forbidden-content fixtures separately. Allow a missing optional file only when the contract permits it. |

When several tests share a helper, reproduce the problem at the narrowest
boundary first. Then exercise a real caller and check which other callers
have the same preconditions. Record direct and inferred coverage separately
in the [audit evidence](test-stability-audit.md#follow-up-evidence).

## Recurring Flake Categories

### 1. Container or action mounts before async data / state settles (`iptv-app`)
- **Symptom:** `press(...)` or `assert!` fails immediately after `open_rail_item`, `right_click`, `drag`, or `scroll` because the shell mounted synchronously while SQLite/EPG/menu state was still loading on a worker thread.
- **Anti-pattern:**
  ```rust
  step(app.wait_for("id:vod-screen"));
  step(app.press("label:/^Generated Voyage ·/"));
  ```
- **Preferred:**
  ```rust
  step(app.wait_for("id:vod-screen"));
  step(app.wait_for("label:/^Generated Voyage ·/"));
  step(app.press("label:/^Generated Voyage ·/"));
  ```
- **Menu enabled state:** Target `role:menuitem[...]` (not `text:...`) when checking `accessibility_state(...).is_ok_and(|s| !s.disabled)`.
- **Startup refresh:** The guide shows a stored source's channels before its startup refresh lands, so a stored row on screen does not mean the refresh is done. A Stalker channel has no portal session until then. Before choosing one, wait for something only the refresh brings: for example, store one channel and wait for the second one the portal serves (`stalker_cancel.rs`).
- **Historical examples:** `vod_episode_end.rs`, `pane_collapse.rs`, `tablet_journey.rs`, `combined_playlists.rs`, `tablet_gestures.rs`, `personalization_order.rs`, `window_store_workflows.rs`, `guide_player_windows.rs`, `guide_nav.rs`.

### 2. Fixed `.idle(...)` or `settle()` waiting for async teardown (`iptv-app`)
- **Symptom:** `app.idle(Duration::from_millis(300))` returns as soon as UI batches go quiet for 300 ms—before async player stop, auxiliary surface release, window hide, or PiP unmount completes.
- **Anti-pattern:**
  ```rust
  step(app.press_window_close("main"));
  app.idle(Duration::from_millis(300)).unwrap();
  assert!(!iptv_app::player_has_source(0));
  ```
- **Preferred:**
  ```rust
  step(app.press_window_close("main"));
  step(app.wait_outside(
      "main playback stopped on close",
      Duration::from_secs(5),
      || !iptv_app::player_has_source(0),
  ));
  ```
  For a negative assertion after the transition has been acknowledged, use
  `app.assert_quiet(duration)` (import `crate::AppHeadlessExt`) and check the
  negative condition. This helper asserts that UI batches went quiet within
  NSH's limit. Background workers may still be running.
- **Historical examples:** `guide_player_windows.rs`, `desktop_workflows.rs`, `pip_control.rs`, `parental.rs`, `multiview_heard.rs`, `cov_mpv_pip_window.rs`.

### 3. Manual clock advancing while waiting on async workers (`iptv-app`)
- **Symptom:** On an unpaused manual clock or in a `for _ in 0..N { run_for(100ms) }` loop, waiting spins simulated app time faster than real workers complete, exhausting the wait budget or expiring unrelated app timers (400 ms long-press, 5 s play bar auto-hide, 4.8 s rate-match dwell).
- **Anti-pattern:**
  ```rust
  let mut app = Headless::start(manual_config).unwrap();
  step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
  step(app.press("id:guide-ui >> label:Local C"));
  step(app.run_for(Duration::from_millis(300)));
  step(app.wait_for(PIN)); // unpaused manual clock advances past 400 ms long-press!
  step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
  ```
- **Preferred:**
  ```rust
  let mut app = Headless::start_controlled(config).unwrap();
  // ...
  step(app.wait_for(PIN)); // controlled clock stays frozen while waiting in real time
  ```
  For debounce/switch-delay waits, advance once (`app.run_for(Duration::from_millis(300))`), then wait at fixed app time with `app.wait_outside(...)`. For work that sleeps on app time (like an import progress loop), use `app.run_until(...)` or `app.wait_for_import(...)`.
- **The reverse: a real-time wait for app-time work.** On a controlled clock, `wait_for` (or `wait_until`, `wait_outside`) for a result that is published only after app time passes (an import's progress loop, a debounce, a refresh publication) can never succeed, yet it can pass when the real-time work happens to win the race. When such a wait times out while an app timer is pending, its error says so right after the timeout:
  ```text
  `… >> text:Refreshed channel` showing never happened in 5000 ms; the app clock is paused and the next app timer is due in 100 ms of app time: if the awaited result needs app time, use run_until or wait_for_import (docs/test-stability.md category 3); on screen: […]
  ```
  The note does not prove the timer was the cause: Patina nearly always has some app timer pending. If the awaited result needs app time, switch to `run_until` or `wait_for_import`. If it does not, the wait is short of real-time work instead. A due time of 100 ms is the import progress loop's `PROGRESS_FRAME`. Waits never end early on this: NSH cannot see Patina's Tokio, SQLite, or mock-server work, so a quiet screen with a pending timer can still be about to change.
- **Combined playlist refresh.** The All playlists grid can already show a
  cached channel while a replacement account import waits for its next 100 ms
  progress frame. In `combined_playlists.rs`, use `wait_for_import` for the
  newly imported row. Keep the original request held until the replacement
  publishes so the test still proves that the app replaced the pending import.
- **A picked playlist file is kept in the background.** The wizard shows the
  chosen file as `<name>, saving…` at once and `<name>` when its private copy
  is kept; Add pressed meanwhile waits for the copy and then starts. Wait for
  the completion signal on screen: the exact `text:<name>` (`text:` matches
  the whole text, so it appears only once the copy is kept). Do not use
  `wait_for_gone("text:<name>, saving…")` alone: it passes before the label
  ever showed. Never wait with a longer wall-clock budget. To hold the copy
  open, use `boundary_delay::hold_next("file_picks", "keep_file")` and bound
  the wait for the hook with `wait_outside("the copy … held at keep_file", …)`
  so a stuck path fails one test with a name (`boundary_delay.rs`). A press
  made while the copy is held has no on-screen sign that it was waited on:
  prove that in the wizard's state (presentation and store tests), and let the
  import that starts after the release be the scenario's signal. To make the
  copy fail for a real reason, block the private `playlists` directory with a
  plain file instead of faking the error.
- **Play Bar recording toggle.** The Record control is unavailable while Stop
  is pending. A system-clock test can let the Play Bar auto-hide before the
  completed job reaches the UI. In
  `play_bar_records_immediately_without_a_form_or_reopening_the_player`, pause
  the app clock while waiting for the recording commit, then advance the
  store's one-second refresh timer. With a six-second delay injected before
  the recording commit, the system-clock fixture timed out waiting for the
  idle toggle. The controlled-clock fixture passed with the same delay and
  15-second wait budget.
- **Historical examples:** `tv_remote_journey.rs`, `rate_match.rs`, `resume_favorites.rs` (#797).

#### The guide-read deadline is off in app scenarios
- **Symptom:** under load or a boundary delay, OK on a game opens its panel or does nothing: a wait for the player, the watch question or the hub closing times out with the clock paused.
- **Cause:** a guide read has `QUERY_DEADLINE` (3 s of real time). A reread that exceeds it publishes the hub with no channels, and a tune's recheck that exceeds it rejects the press. A wait before the press cannot help: the read can expire after it.
- **Fix:** `isolated.rs` starts every scenario with `IPTV_TEST_QUERY_DEADLINE=off`, which lifts that standard deadline only (a shorter `InspectionControl::timeout` still expires). To see the deadline act, export `IPTV_TEST_QUERY_DEADLINE=real` and delay one read past 3 s (`IPTV_TEST_BOUNDARY_DELAY_OPERATION=store_results`, `_PHASE=analyze`, `_OCCURRENCE=<n>`).

### 4. Stale-state waits & premature baselines (`iptv-app`)
- **Symptom:** Waiting on a selector already visible before the action (`id:app-update-notice` sitting underneath a PIN modal) or snapshotting a counter (`let detour = opens(3)`) before an in-flight async transition completes.
- **Preferred:** Wait for the previous overlay/control to disappear (`wait_for_gone("id:parental-layer >> text:Enter parental PIN", ...)`), or wait for the in-flight transition's post-condition before sampling the baseline.
- **Historical examples:** `app_updates.rs`, `multiview_heard.rs`, and the Cast picker in `casting.rs` (the handoff clears before the picker closes on screen).

### 5. State a test recorded itself, read without a wait (`iptv-app`)
- **Symptom:** A batch observer (`app.observe`) or a fake records state (`tv.player` mounts, `source` props, cast events), and the test reads it right after an action, or after a wait on a neighboring fact. An observer records only when the test applies the app's batches. `player_opens(n)` and `player_has_source(n)` count on the engine thread before the batch with the new `source` reaches the observer. A fake that clears a flag and then records its event can be caught between the two.
- **Anti-pattern:**
  ```rust
  step(app.remote_tap(RemoteKey::Right));
  let player = *lifetime.lock().unwrap().players.first().expect("one tv.player");

  step(app.wait_outside("reopened", WAIT, || iptv_app::player_opens(0) == before + 1));
  let token = props.lock().unwrap()["source"]["token"].clone(); // may still be the old one
  ```
- **Preferred:** Record into a `recorded::Recorded` (`tests/app/recorded.rs`). It has no plain read. Wait for the state you need, and assert on the copy the wait returns. To check that something did not happen once a wait acknowledged the transition, use `never`:
  ```rust
  let lifetime = Players::default(); // tv_shared_controls: Recorded<Lifetime>
  // ... record_players_into(app, lifetime.clone()) in the launch's setup hook
  let player = lifetime.first_player(app); // waits until a tv.player mounted
  let seen = lifetime.wait(app, "Local B plays", WAIT, |l| l.sources.last().is_some_and(|u| u == B));
  assert_eq!(seen.sources, [B]);
  lifetime.never("an unknown number tuned", |l| l.sources != [B]);
  ```
  Put the recorded fact itself in the wait condition: wait on the event a fake records, not on a flag it sets just before.
- **Observers see the whole start:** pausing a controlled start's clock applies the batches the engine has sent by then. On a slow runner that includes the first frame, before a launch's setup hook can call `observe`. The first observer set before anything else is applied gets those batches replayed (`Headless::observe`, #792).
- **Guardrail:** `observers_record_into_recorded_state` keeps a shrink-only list of observers that lock state of their own.
- **Historical examples:** `tv_remote_journey.rs` (#792), `recordings_transport.rs`, `casting.rs`.

### 6. Debug-build CPU spikes, unscaled waits, and timing assertions
- **Symptom:** Unoptimized debug-build PBKDF2-SHA256 hashing at 210,000 iterations (`parental_repo.rs`; PIN setup hashes both PIN and recovery code) exceeds 5–10 s under 6× parallel CI load; unscaled `Instant::now() + 5s` loops or `occupy_writer(3s)` bypass `IPTV_TEST_WAIT_SCALE` (which macOS and Windows CI set to `2`).
- **Preferred:**
  - Use `Duration::from_secs(20)` for PBKDF2 PIN setup/verification waits. After `unlock`, wait for the check itself with `parental::wait_for_unlock` (the PIN card leaves once the store worker has verified), then wait for the destination at its own bound, so the hash is not part of the destination's wait.
  - Scale any custom wall-clock deadline with `crate::isolated::scaled_duration(...)` (or use `Headless::wait_outside`, which scales automatically).
  - Use `iptv_app::hold_writer()` instead of `occupy_writer(Duration)`.
  - Count work in parser regression tests. A load change between input sizes can skew even a comparison of the fastest runs.
- **Historical examples:** `archive_external.rs`, `app_updates.rs`, `foundation_repair.rs`, `recordings_transport.rs`, `combined_playlists.rs`, `guide_check_recovery.rs`, `tv_replay.rs`, `desktop_workflows.rs`, `parental.rs`.

### 7. Paused Tokio time (`start_paused = true`) vs real I/O or `spawn_blocking` (`iptv-net`)
- **Symptom:** With `tokio::time::pause()`, Tokio auto-advances virtual time whenever all tasks are parked—including while real loopback TCP or `spawn_blocking` file I/O is in flight—tripping deadlines prematurely. Measuring elapsed time with `std::time::Instant` under a paused Tokio clock also measures real wall time instead of virtual time.
- **Preferred:**
  - Pair `#[tokio::test(start_paused = true)]` on loopback sockets with `pace_socket_clock()`, `crate::playback::use_inline_relay_runtime()`, and `tokio::time::Instant`.
  - When testing `spawn_blocking` + loopback socket stalls, bound virtual-time advance passes tightly (e.g., at most 2 passes) so regressions in the timeout constant are not masked.
- **Historical examples:** `crates/iptv-net/src/live/tests.rs` (`#671`, `#672`, `#684`), `crates/iptv-net/tests/it/recording.rs`.

### 8. Wall-clock & OS-scheduler races in runtime/network mocks (`iptv-runtime`, `iptv-net`, `iptv-cast`)
- **Common hazards:**
  - **Pending work can precede queue insertion.** In the [import shutdown
    failure on #1027](https://github.com/teng-lin/patina-iptv/actions/runs/49605324236/job/152775187770),
    the pending counter could rise before the worker submitted its request.
    Shutdown could then close admission first. Hold the writer, wait for
    the worker to acknowledge submission, close admission, release the
    writer and check the reply and worker exit separately. A queue count
    alone proves neither submission of this request nor its completion.
  - **Mock `peak == 1` vs loopback FIN delivery:** When a client closes connection 1 and opens connection 2, the OS can deliver SYN on connection 2 in the same epoll batch as FIN on connection 1 before connection 1's server task runs `Drop`.
  - **Edge-triggered `Notify::notify_waiters()`:** Lost wakeups whenever the receiver is suspended inside `write_all().await` or between two `select!` blocks. Use `tokio::sync::watch::channel(false)` (wrapping `wait_for` in `async { let _ = rx.wait_for(...).await; }` inside `tokio::spawn` `select!` so the `!Send` `watch::Ref` is not held across awaits).
  - **Silent poll-loop fallthroughs:** `for _ in 0..100 { if ready { break; } sleep(20ms).await; }` silently proceeds on timeout and causes confusing downstream panics. Always assert the condition against an explicit deadline.
  - **Finite mock trickles & tight `accept()` / `elapsed()` bounds:** Keep trickling servers open until aborted/closed; cancel idle mock listeners via a `watch` channel with a `biased;` final drain rather than a 350 ms `accept()` timeout; leave adequate CI scheduling headroom on wall-clock bounds.
  - **Ephemeral port bind-and-drop TOCTOU:** Dropping a `127.0.0.1:0` listener/UDP socket and rebinding/connecting to that port races parallel tests. Prefer port `0` or an owned bound-but-not-listening socket.
- **Historical examples:** `crates/iptv-runtime/src/recordings/shared_tests.rs`, `crates/iptv-runtime/src/recordings/tests.rs`, `crates/iptv-runtime/src/store_service/mod.rs`, `crates/iptv-net/src/live/soak_tests.rs`, `crates/iptv-net/src/playback.rs`, `crates/iptv-cast/src/airplay/tests.rs`.

### 9. Recording fixtures size admission for the runner's temporary volume
- **Symptom:** A record-now test times out waiting for a durable job because an hour-long fixture exceeds the free space estimated for the capture on the runner's temporary volume.
- **Preferred:** Give the synthetic airing a short remaining duration that stays clear of the recorder's one-hour fallback. Keep the real space check and verify the stored job uses the airing's end.
- **Reproduction:** Run the Sports recording scenario with its `TMPDIR` on a private temporary volume that fits the short airing and cannot fit an hour at the recorder's estimated rate.

### 10. OS resource teardown races in packaging

- A macOS disk image can stay registered with DiskImages after the creating
  command returns. A later command that needs the backing file can fail or
  wait on a lock that the registered device still holds.
- Detach the image's backing device, confirm it has disappeared from
  `hdiutil info`, and check the backing lock before handing the image off.
  Release failed lock probes before collecting diagnostics or polling.
- Reproduce the lifecycle with a fake delaying deregistration and a native
  synthetic image held open by DiskImages.

---

### 11. Platform-specific capabilities and observations
- **Check the capability before waiting for a notice.** In `archive_external.rs`,
  the fake handler controls availability only on hosts that support external
  playback (Linux and Android). macOS and Windows go straight to internal
  playback. Check the captured channel and restart on every host. Wait for the
  fallback notice and its expiry only where the handoff can be attempted.
- **A flush is a slow call on a loaded Windows runner; count them.** A
  picked 210-byte playlist took 11.6 s to keep, so the wizard's 10 s wait for
  its name timed out (`present_started_callers`). The write staged its
  database with SQLite's default `synchronous=FULL`: thirteen flushes for one
  tiny document, about 0.9 s each under the runner's parallel disk load.
  Stage a file that is renamed into place after one explicit `sync_all` with
  `synchronous=OFF`. To reproduce, preload a shim that delays `fsync` and
  `fdatasync`: 13 flushes at 900 ms took 11.7 s before, one flush 0.9 s after
  (`a_staged_document_leaves_the_flushing_to_the_final_sync` guards the
  setting). Do not widen the wait.
- **A generated player must not depend on the developer's host.** The fake
  `vlc` in `archive_external.rs` runs with a replaced `HOME`. It failed with an
  empty event log when `TMPDIR` was mounted `noexec` or `python3` was a shim
  that needed the real `HOME`, and with `transport-error` when `http_proxy` was
  set. Keep such a script beside the test binary, name a system interpreter,
  bypass proxies for loopback requests and check that it runs before the
  scenario waits on it.
- **Read live recording metadata from the file handle.** In `two_roots.rs`,
  Windows directory enumeration can return an old size while the recorder
  still has the file open. Use the directory entry to find the partial file,
  then open it and check its length on the handle. Wait for both a media packet
  and the recording inhibitor before closing the first window.

### 12. Process-wide test hooks installed by more than one non-isolated test
- **Symptom.** A test fails only when run alone, filtered, or beside a
  different set of tests, and passes in the full suite. libtest runs the
  `#[test]`s of one binary as threads of one process, so a `static` that test
  code writes (a gate, a handler, a counter that is read back, a `set_*_for_test`
  global) is one slot for every test beside it. Two tests that install into it
  overwrite or release each other's value. The full suite passes by ordering
  luck: the colliding tests happen to run apart.
- **Example.** `WORKER_GATE` in `headless_contract.rs` was one slot that two
  tests installed a held worker into. Run filtered, one test's gate was
  replaced by the other's (#1216). Each test now takes a key from a counter
  and the slot is a map, `WORKER_GATES`, keyed per test.
- **Fix.** Scope the hook per test (a key, an origin or port the test owns) or
  per app instance (a field of the object the test builds, a `thread_local!`
  its own thread reads), or start the tests that use it with `isolated!()` so
  each has a process of its own. Serialise with a lock held for the whole run
  only when scoping is impossible, and say so in the row. Do not widen a
  timeout or retry.
- **Check.** `architecture::shared_test_hooks` rejects a writable static or
  `thread_local!` that test code writes and two or more non-isolated tests
  reach, unless a row in
  [shared-test-hooks.tsv](../crates/iptv-app/tests/app/architecture-data/shared-test-hooks.tsv)
  names its owning functions and why it is safe. The list only shrinks:
  `IPTV_ARCHITECTURE_BLESS=1` removes rows and never adds one.

## Automated Guardrails & Verification

The Linux validation plan runs the app architecture tests. Run just the
stability checks locally with

```bash
cargo test --locked -p iptv-app --features test-support --test app -- architecture::stability:: architecture::shared_test_hooks::
```

(The second filter is the last row of the table below. `check-plan.py architecture`
runs every architecture check.)

The [source checks](../crates/iptv-app/tests/app/architecture/stability.rs)
scan `crates/iptv-app/tests/app/` outside the architecture checks themselves.

| What fails | What to use |
| --- | --- |
| A `wait_until` predicate that ignores the screen or cannot be resolved | `wait_outside` for external state, a screen-reading closure for UI |
| Direct NSH Headless use, including in app source | Patina's `Headless` wrapper |
| Selector literals in plain-text `shows` calls | `screen().matches(...)` |
| Conditional polling loops that move app time | Advance a known timer once, then wait on the result |
| More observers locking private state in a file | `recorded::Recorded` |
| New `Headless::start` or `start_with_text_engine` calls | `start_controlled` or `start_controlled_with_text_engine` |
| New free-function `sleep` or direct `.idle` calls | Wait on the post-condition, or use `assert_quiet` for UI quiescence |
| New `Instant::now() + Duration::…` deadlines | `crate::isolated::scaled_duration` or a scaled harness wait |
| New `occupy_writer` or `.notify_waiters()` calls | `hold_writer` or a watch channel |
| New `#[ignore]` attributes | Keep the scenario enabled and fix the race |
| A static or `thread_local!` that test code writes and two or more non-isolated tests reach | Scope it per test or app instance, use `isolated!()`, or a reasoned row in `shared-test-hooks.tsv` (category 12) |

The five rows above the last one use [test-stability.tsv](../crates/iptv-app/tests/app/architecture-data/test-stability.tsv).
Each count belongs to a file, function name and rule. After removing legacy
calls, run the following command and review the deletions. It refuses new
entries and increases. For a rename, move the existing entry with the function.

```bash
IPTV_ARCHITECTURE_BLESS=1 cargo test --locked -p iptv-app --features test-support --test app -- architecture::stability::stability_exceptions_only_shrink
```

The last row (a shared test hook) uses
[shared-test-hooks.tsv](../crates/iptv-app/tests/app/architecture-data/shared-test-hooks.tsv),
one row per static with its owning functions and the reason it is safe. Its
filter is `architecture::shared_test_hooks::`; blessing removes the rows of
statics that are gone and never adds one:

```bash
IPTV_ARCHITECTURE_BLESS=1 cargo test --locked -p iptv-app --features test-support --test app -- architecture::shared_test_hooks::process_wide_test_hooks_are_isolated_scoped_or_listed_with_a_reason
```

These checks recognize source patterns. Aliases and indirect calls can escape
them. Reviewers still need to verify that the target changed after the action,
the wait observes the right state, and a timeout increase or retry does not
hide a race. For flake fixes, include the category and fail-before/pass-after
evidence in the PR.

### Runtime checks

The Linux `cargo test` parent requires every isolated scenario to have zero
uncontrolled starts. This includes starts inside shared fixtures and each
restart in a scenario. Use `Headless::start_controlled` even when measuring
wall time. Use `Instant` for elapsed time and advance only the app timers
needed for the action. The harness contract tests exercise clock modes
directly outside the isolated scenarios.

A filtered run checks only the scenarios it executes. Nextest runs without
this parent. On every platform, successful real-time waits on a paused
clock reject unexpected changes in app time after startup.

To audit a passing scenario and reproduce its delay sequence, run

```bash
out=$(mktemp -d)
mkdir "$out/hits"
IPTV_TEST_STABILITY_DIR="$out/audit" IPTV_TEST_BOUNDARY_DELAY_LOG="$out/hits" \
  IPTV_TEST_BOUNDARY_DELAY_MS=60 IPTV_TEST_BOUNDARY_DELAY_SEED=48291 \
  cargo test --locked -p iptv-app --features test-support --test app -- \
  --exact guide_pages::older_days_are_read_in_when_browsing_back
```

Each audit file contains JSON lines for one process. The start record
identifies the scenario. Other records include an action, category, source
location when available and the number of armed runtime delays. No screen
text or selector is recorded. Review these as clues, even on passing runs.

- Category 4 compares the first direct `id:` wait after a wrapped press,
  drag, key or Back action against the earlier visible node and test ID.
  A control can intentionally persist. Other NSH actions can bypass the
  wrapper.
- Categories 2 and 3 report overlap between injected runtime delays and
  UI quiescence, teardown or explicit clock advancement. The count covers
  the process's armed runtime hooks only. DNS and uninstrumented workers
  are outside that count.
- Without a seed the delay is fixed. With an unsigned seed the chosen delay
  ranges from zero through the configured maximum. Hit logs record the
  actual delay, seed, operation, phase, surface, occurrence and outcome.
  Reusing the same seed and filters reproduces delays for the same sequence
  of hits. OS scheduling and the order in which workers arrive can vary.

Validation compares the guide's final programme membership under zero delay
and seeded mixed delays. Linux runtime tests use Loom to explore the worker
gate's release and acknowledgement orderings. PR and nightly boundary sweeps
upload audit files alongside hit logs. The scheduled run also exercises
guide, casting, picker and DNS scenarios with the workflow run ID as seed.

### Boundary-delay testing

Reproduce and verify async boundary races locally with

  ```bash
  IPTV_TEST_BOUNDARY_DELAY_MS=250 IPTV_TEST_BOUNDARY_DELAY_OPERATION=<seam> \
    cargo test --locked -p iptv-app --features test-support --test app -- <scenario> --exact
  ```
  The `boundary-delay-sweep` CI workflow sweeps all `iptv-app` scenario modules
  (discovered from `cargo test --test app -- --list`, minus
  `NON_SCENARIO_APP_MODULES`) for `store_results` alongside the targeted seam
  modules for `source_preparation`, `cast`, `file_picks`, `import_publication`,
  and `dns`:
  - Failed scenarios at delays above 60 ms are re-run alone at **60 ms**.
    Failures that reproduce at 60 ms and are not listed in
    `tools/ci/boundary-delay-known-failures.txt` (one `<operation> <scenario> <#issue>`
    entry per line) **fail the nightly run**.
  - Failures only at 250 ms (passing when re-run at 60 ms) are reported without
    failing the job.
  - Listed known failures that pass emit a warning so the list shrinks as fixes
    land.
  - Targets with zero delayed calls are reported as **not exercised** (even when
    they fail, so unrelated failures are not blamed on the delayed seam).
  - Pull request sweeps stay report-only and outside the required Validation
    merge gate.

### Work ledger (report-only)

The engine cannot see work outside it: store jobs, the refresh pool, the
file-writer queue, `NetClient` requests, `host::background` threads and Tokio
tasks. `iptv_import::work_ledger` counts that work in flight. It exists only in
test builds (`iptv-runtime/test-support`) and nothing waits on it or fails
because of it. To see what was in flight at every scenario action:

  ```bash
  IPTV_TEST_WORK_LEDGER_DIR=/tmp/ledger \
    cargo test --locked -p iptv-app --features test-support --test app -- <scenario>
  ```
  - Each process writes `<pid>.jsonl`: one `action` row for every `press`,
    `press_now`, `long_press`, `drag`, `drag_and_hold`, `press_key` and `back`
    that ran with tokens held (token names are an operation and its start site,
    never data), and one `summary` row per scenario.
  - A token starts when work is queued or spawned and ends when its result has
    been delivered to the awaiting task, or the work is dropped, not when the
    I/O call returns. A job parked on a hold (`hold_next`, `hold_writer`,
    `TestGate`) holds no token. Long-lived producers wrap their start in
    `work_ledger::long_lived("<name>")` and take none.
  - The architecture test `architecture::spawns` rejects a new raw
    `std::thread::spawn`, `thread::Builder`, `tokio::spawn` or `spawn_blocking`
    in `iptv-app`, `iptv-runtime` and `iptv-net` outside the hooked wrappers.
    The existing ones are in `raw-spawn-sites.tsv` with a reason, and the list
    can only shrink.
