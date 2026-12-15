# Which operations should Patina share?

14 December 2026 · Linux · revision `7c8a551b2` · NSH `24aaed6ca`

**Implementation follow-up.** The findings and reproduction steps below
describe the audited revision. The subsequent fix shares recording submission
between Guide and Sports. Sports carries the original title, subtitle, window
and source incarnation to the writer. Both guide-removal regressions failed
on the audited implementation and passed with the fix. The parental store
now shares the prompt decision while keeping the two completion modes.
See [current recording behavior](../architecture.md#recording-parental-access-and-vod).

**Start with the identity of what the viewer asked to record.** The app already
shares recording submission, PIN presentation, stream resolution, capacity
accounting and playback history. The most consequential difference is what
each caller asks the database to verify before accepting a recording.

This audit follows five native journeys from selection to the effect the
viewer gets. It includes the Guide Record key and fullscreen toggle as
different ways to record live TV. It covers verified live Sports choices,
ordinary channel tiles and the Sports tile variant. VOD, archive playback,
casting, provider implementations and device performance are outside scope.
See the [earlier feature review](2026-12-12-feature-migration.md) for the
store migration baseline.

## Five journeys

| User action | What the caller supplies | When the operation takes effect | What must survive failure |
|---|---|---|---|
| [Watch live TV](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L443) | Channel and destination. A delayed choice carries playlist identity. | [Viewing admission](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/parental.rs#L357) checks the grant and reserves capacity before activating access. Ordinary main selection uses history on start. | A denied switch leaves the previous unlock and reservation intact. A late reply cannot retire a newer tune. |
| [Watch a verified game](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/sports_tune.rs#L530) | Event, airing, evidence and destination | [Reserve](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/parental.rs#L421) without consuming the grant. [Recheck](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/sports_tune.rs#L1041) the prepared source, airing and prior session before switching. Main history waits for Ready. | Abandon only the staged reservation on failure. A superseded game must never earn history. |
| [Record live TV](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L395) | Guide supplies the selected airing. Fullscreen supplies the playing channel and may instead stop a job. | Both call `start_request`. The [writer](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-store-sqlite/src/recordings.rs#L213) checks authority inside the transaction. Acknowledgement follows persistence. | A moved Guide selection stays valid, a replacement source must fail. Keep fullscreen Stop available for an overrun. |
| [Record a verified game](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/recordings.rs#L85) | Sports verifies the game, then passes a row, minute and validity callback to Recordings. | The callback rechecks the original context after an access check. The shared writer receives no original airing. | Closing fullscreen details is expected. Changing the originating player session invalidates the pending action. An accepted job belongs to the runtime. |
| [Add a tile](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/multiview.rs#L443) | Picker request, channel identity and slot being replaced | [Ordinary tile](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L1013) rolls back while a PIN is pending and can restore an eligible slot. A [Sports tile](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/sports_tune.rs#L564) stages the game first. | Canceling the picker or losing capacity cannot steal another slot, retire the main tune or restart main playback. |

## Operation catalog

Each row classifies a responsibility for these callers only. **Keep** means
the shared implementation already fits. **Adopt** means an existing capability
can cover another caller. **Extract** identifies a repeated decision.
**Strengthen** means a guarantee can be lost across a handoff. **Separate**
means different outcomes are required for the same inputs.

| Operation | Owner and contract | Decision |
|---|---|---|
| Capture and remap a live selection | [Guide](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-guide/src/combined.rs#L416) maps row to channel key and playlist identity, then back to a current row or no result. [Browse](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/browse_playback.rs#L83), [PIN](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L1010) and [tile picker](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/multiview.rs#L454) use it. | **Keep.** Review new waits for adoption. No missing use established on these three paths. |
| Verify a game | [Sports runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/sports.rs#L1421) checks publication, import, expiry, dismissal and exact fixture evidence, including subtitle. Both Sports routes use this authority. | **Keep.** A channel key or title cannot prove the matchup. |
| Bind the selected program to the write | [Guide](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/shell/input/guide_actions.rs#L97) uses [recording_target](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-guide/src/lib.rs#L664) to capture the original listing and incarnation separately from the adjusted capture window. | **Adopt** for verified Sports as an additional constraint. Preserve its stronger checks. |
| Decide which PIN prompt to show | [Immediate access](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L520) and [grant handoff](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L593) both translate a locked result and PIN presence into Unlock or New. | **Extract** just this decision when it changes. Presentation and [completion](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L461) already converge. |
| Activate access | [Runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/parental.rs#L349) commits ordinary playback after reservation. Sports borrows a grant during preparation. [Recording](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/recordings.rs#L868) checks active access and captures a permission snapshot. | **Separate.** One universal successful authorization result would hide when access changes. |
| Check and wait for capacity | [Runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/recordings/shared.rs#L599) reports Available, Closing or Full. A completed wait gives no reservation. | **Keep.** All three playback callers use the same wait. |
| Retry after capacity changes | [Secondary tune](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L891) checks the pending tune and remaps its channel. [Sports](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/sports_tune.rs#L786) retries verification once. [Picker](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/multiview.rs#L457) allows cancellation then checks fit again. | **Separate.** Main playback does not unconditionally take the secondary wait path. |
| Resolve a stream | [Runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/playback/resolve.rs#L96) scopes delayed lookups by purpose. [Player](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/player.rs#L2352) and [Sports](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/sports_tune.rs#L832) use it when a link requires resolution. | **Keep.** Callers retain responsibility for the destination and freshness. |
| Install main playback | [Player](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/player.rs#L176) feeds ordinary and already prepared Sports starts into `start_main`. | **Keep.** Preserve the mounted player and prior session during preparation. |
| Credit history | [Selection and player](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/player.rs#L928) bind timing and history to request and session. [Tile startup](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/playback/player.rs#L1115) has no main history entry. | **Keep.** Timing is already a policy input. Do not infer it just from the screen name. |
| Find a job to stop or suppress a duplicate | [Toggle](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-presentation/src/recording.rs#L382) accepts a still-recording job past its nominal end. [Duplicate check](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L499) asks whether the time window still covers now. | **Separate.** One shared active-job predicate would change at least one result. |
| Choose a recording window and submit | [RecordingsStore](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L488) checks duplicates, adjusts the window and requests access. [Live port](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/shell/ports/recordings.rs#L130) delegates to one runtime operation. | **Keep.** An hour-long fallback applies when fewer than 60 seconds remain. Preserve the caller's original target separately. |
| Validate and persist recording | [Runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/recordings.rs#L975) always checks the admission's source and permission. [SQLite](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-store-sqlite/src/recordings.rs#L947) additionally checks the original listing only when supplied. | **Strengthen** the Sports handoff. Reuse this transaction. |
| Stop or cancel | [Action dispatch](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L549) preserves the selected action. [Runtime](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/recordings.rs#L1044) distinguishes canceling a pending job from stopping capture. | **Separate.** A scheduler claim must never turn a delayed Cancel into Stop. |

## Findings and work order

### 1. Preserve the selected Sports listing through the write

**Observed in both Sports entry points.** A recording job kept the game's
title even when its entire stored guide disappeared after verification and
before the job was accepted. The initial UI decision was valid. The stored
listing was gone by the time the transaction began.

[Sports](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/recordings.rs#L104) checks the
originating session or Hub visibility and the verified game in a callback.
[Recordings](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L445) resolves
an `Origin` into a request, then calls `start_request(request, None, current)`.
After the final callback, recording admission can still wait for services,
accounts or space. The [general admission check](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/recordings.rs#L73)
protects permission and source identity. It cannot identify the game.

I paused the runtime immediately before it queued the writer, checked for
zero jobs, removed only the stored EPG through a second store connection,
verified its absence and released the writer. The comparison used the
existing Guide target with a required listing, kept Sports' validity
callback and passed the original target into the shared submission path.

| Synthetic case | Hub jobs | Fullscreen details jobs | Playback |
|---|---:|---:|---|
| Current code, guide intact | 1 | 1 | Same player and open count |
| Current code, guide cleared before write | 1 | 1 | Same player and open count |
| Comparison, guide intact | 1 | 1 | Same player and open count |
| Comparison, guide cleared before write | 0 | 0 | Same player and open count, stale-airing notice |

**Interpretation.** For a verified game, I recommend refusing a request
when its original listing can no longer be verified at acceptance. This is a
proposed product rule. The experiment establishes durable job creation after
guide removal. It does not establish a wrong video stream, a parental bypass,
or how often a user can cause this ordering. The test used unlocked channels.
[Blocked listings are normally filtered](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-runtime/src/sports.rs#L1227)
before a Sports recording choice appears.

**Smallest production change to evaluate.** Give Recordings a named entry
for a verified airing that preserves the existing capability, busy, access
and session checks. Keep the Sports-specific evidence test. The SQLite
target compares incarnation, channel, exact stored title and window. It
cannot establish subtitle, fixture freshness or Sports publication identity.
A title correction alone could cause a refusal. Confirm that trade-off and
test it alongside a changed program, replaced playlist and unchanged listing.

Avoid copying the experimental shortcut into production. It exposes
`start_request` and bypasses the normal origin adapter. A durable API should
retain one submission path. It should also remove the hidden convention
where supplying a validity callback disables remembered-request reuse
([record_origin](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L445)).
Specify which request to use independently of how its caller expires.

Keep the fullscreen channel toggle separate. Imposing the Guide selection's
original end time on that path could reject a channel recording when a PIN
crosses the program boundary, despite its [fallback window](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/recordings.rs#L23).
Keep the Guide's unlisted-slot behavior too. A previously empty slot becoming
listed is a change in selection.

### 2. Consolidate the PIN prompt decision only when it earns a smaller change

Two branches in [request_if](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L535)
and [request_grant](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L605)
map the access result and PIN presence to proceed, unlock, set up or report
unavailable. This is the clearest repeated decision. The dialog already
has one owner. A private decision function would suffice.

A shared async wrapper would also have to handle a subtle difference.
A handoff checks its ticket and removes its cancellation callback **before**
checking whether the caller is current. Leaving that callback in the gate
could let the next [begin_gate](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L211)
run it. Dismissal of an old visible prompt must leave a newer check alone.
Lifecycle abort retires both. A terminal error has special behavior for a
[cancellable handoff](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/stores/parental.rs#L1141).

**Decision test.** Change one prompt rule on paper or in a disposable branch.
Today the locked-without-PIN choice has two independent branches. Accept a
helper if the same rule changes in one place, existing callers stay intact
and no feature flag is needed. Test a delayed check A superseded by B in
both completion modes, a stale caller followed by another request, and
cancellation exactly once. Keep the existing code if only the syntax shrinks.

### 3. Audit adoption before adding another operation

Channel identity has a useful history. `d52f610d4` introduced shared
capture and resolution. `638dc0a0b` applied the rule to picks waiting for
capacity. `abf9d2594` applied it to startup resume. `c729ba0d4` tightened
the check before startup unlock. This is evidence of missed callers in
earlier revisions. At this revision, [startup](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L808),
[secondary capacity replies](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L335)
and the picker all resolve the original choice.

For the next delayed selection, exercise three orders. A row move under the
same playlist should select the original channel once. Replacing the playlist
under the same key should yield zero starts. A newer choice must survive the
older reply. [Existing capacity tests](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/src/root/live_tune.rs#L1423)
cover the decision, and the [window scenario](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/tests/app/guide_player_windows.rs#L919)
shows where to hold the actual wait. Extending those three orders to the
mounted ordinary picker is a coverage opportunity. The audit found no reason
to merge the retry controllers.

## Verification and reproduction

**149 distinct baseline checks passed** across two overlapping app runs and
two library runs. These comprised 89 architecture checks, 15 catalog checks
and 45 behavior tests. Eight parental tests ran twice and count once. The
harness also listed two ignored catalog printing utilities. No baseline
test failed. This was focused Linux coverage with the native headless
harness, generated data and local streams. No device tests or UI benchmarks
were run. The comparison runs below are separate from those counts.

Run the baseline from the repository root with the sibling NSH checkout
at the revision in `nsh.rev`.

```sh
cargo test --locked -p iptv-app --features test-support --lib --test app -- \
  parental::tests:: record_now_never_asks recording_a_verified_game \
  full_screen_program_details_record a_pin_protected_channel_offers_no_game_panel_row \
  record_key_keeps_the_airing replacing_a_source_during_record \
  a_verified_tile_reauthorizes architecture:: catalog_lint::
cargo test --locked -p iptv-app --features test-support --lib --test app -- \
  root::live_tune:: playback::browse_playback:: stores::parental:: \
  play_bar_records_immediately record_key_and_channel_menu_start \
  ordinary_tv_enters_history a_published_game_without_ready only_the_last_game_to_start \
  a_verified_game_adds_a_tile a_real_connection_limit_adds closing_during_live_authorization \
  guide_context_menu_opens_auxiliary a_new_sports_watch_replaces
cargo test --locked -p iptv-runtime --lib -- admit_and_reserve_viewing_is_atomic \
  a_queued_recording_rechecks recording_admission_cannot_follow \
  a_missing_guide_listing_is_refused record_now_uses_the_reported staged_verify_grants
cargo test --locked -p iptv-presentation --lib -- record_toggle_only_matches
```

The two evidence patches are **independent experiments**, each based on
`7c8a551b2`. Use a fresh disposable checkout for each. Both use the same
synthetic [Sports journeys](https://github.com/teng-lin/patina-iptv/blob/7c8a551b2df4a360eea4c46f4f769bbbbfc1279d/crates/iptv-app/tests/app/sports_playback.rs#L1809)
and a test-only hold before submitting the database write.

- [Observe existing behavior](2026-12-14-operation-evidence/observe.patch)
  clears the EPG and retains the original positive assertions. The two passing
  tests demonstrate acceptance with the listing gone.
- [Compare a required listing](2026-12-14-operation-evidence/compare.patch)
  includes the experimental handoff, two unchanged controls and two removal
  tests. All four passed. Neither patch is installed in the app.

From the audit checkout, run the following for each patch, setting
`experiment` to `observe` or `compare`. The temporary sibling shares
the same pinned NSH checkout.

```sh
experiment=observe
work=$(mktemp -d ../operation-audit-XXXXXX)
git clone --local --quiet --no-checkout . "$work"
git -C "$work" checkout --quiet --detach 7c8a551b2
git -C "$work" apply "$PWD/docs/plans/2026-12-14-operation-evidence/$experiment.patch"
(
  cd "$work" || exit 1
  cargo test --locked -p iptv-app --features test-support --test app -- \
    recording_a_verified_game full_screen_program_details_record audit_removed_guide
)
```
