# Sharing decisions across workflows

When a business rule changes, how many callers must understand the change?
When a new caller arrives, how many steps must it remember to get right?

Use these questions to review a workflow. A good result is a rule that can
change in one owner and a caller that can request a complete operation.
Counting imports or root calls alone cannot tell us whether we got there.

[Choose a layer](../architecture.md#where-a-piece-of-code-belongs) ·
[Recognize failure patterns](#recurring-failure-patterns) ·
[Compare designs](#refactoring-scorecard) ·
[Check the boundaries](#what-we-enforce)

## Five principles

### 1. Put the decision with the owner of its inputs

[Schedule](../../crates/iptv-core/src/guide.rs) knows whether a channel or
its group is blocked. Playback asks `schedule.playback_eligibility(channel)`.
A background resume can stop quietly. A player can explain the reason.
Neither consumer has to interpret organization flags. A hidden channel can
still be eligible. The menu needs the underlying block reason to edit it.

Ask what happens if the rule gains a new input. Change the owner and its
tests. If multiple consumers must assemble a new argument list, the decision
is still distributed. This applies even to callers of a shared pure function.
[CastStore](../../crates/iptv-app/src/stores/cast.rs) reads the live signals
and calls presentation. [CastPlayback](../../crates/iptv-app/src/wiring/cast_playback.rs)
delegates that question to the store. Keep reactive reads reactive and
action-time checks fresh.

### 2. Separate capability, eligibility, authorization and orchestration

Consider recording a game after a PIN prompt. The final capture needs a
source and a time window. Getting to that point requires several decisions.

| Question | Who answers it | What must stay distinct |
|---|---|---|
| Can this platform record? | Host and runtime | Worker availability and platform support |
| Can this airing be recorded? | Domain or feature owner | Source, airing and current availability |
| May this request proceed? | Parental authority and runtime | Target-specific permission and its lifetime |
| Is this still the selected airing? | Writer at commit | Source incarnation and original listing, even if the capture window changed |
| Should this screen continue? | Application workflow | Cancellation, selection and screen lifetime |
| What should the viewer see? | Presentation and view | Offer, reason, prompt and feedback |

[The recording audit](../plans/2026-12-14-operation-audit.md) traces the
shared steps in Sports and Live TV. [#953](https://github.com/teng-lin/patina-iptv/pull/953)
preserved the Sports listing through the write. Share the admission operation
while keeping each workflow's selection and recovery behavior explicit.

### 3. Give callers one complete operation

If every caller must remember an airing before opening its description,
the operation that opens the description should capture it. Test every entry
point, including search. Where cancellation and restoration differ, name the
transitions and make their outcomes explicit.

Inject required dependencies at construction. In the experimental Chrome
variant, a caller could construct a player, forget to bind its controls and
silently lose mode changes. A lookup had become an ordering requirement.
Use a constructor or builder that returns a ready value. If the dependency
cannot be supplied there yet, keep the lookup. Reserve optional capabilities
for cases where absence has defined product behavior.

### 4. Preserve identity and authority across waits

Capture the viewer's intent before a PIN, refresh or asynchronous operation.
After the wait, validate the request at the boundary that owns the answer.
A screen can close while the grant remains valid. A playlist can be replaced
while its numeric ID stays the same. A valid prompt result cannot establish
either condition.

For recording, hold the write, change the grant or replace the listing, then
release the write. Assert that no recording was created for the replacement.
Pair that test with an unchanged-target success case. See the
[runtime tests](../../crates/iptv-runtime/src/recordings/tests.rs) for
`a_queued_recording_rechecks_the_grant_in_the_accepting_writer` and the
[SQLite tests](../../crates/iptv-store-sqlite/src/recordings/tests.rs) for
`recording_matches_the_selected_listing_at_write_time`.

### 5. Measure the responsibility left with callers

Follow the normal entry point, failure, cancellation and disposal. Compare
all dependencies along that path, including construction, callbacks and
forwarders. Count any new obligations, including ordering and timing.
A view that formats a value and a caller that makes an admission decision
from the same value require different reviews.

## Recurring failure patterns

These are questions for review. An observed dependency is a reason to
inspect behavior. To call it a defect, show the outcome on the affected
path. More than one pattern can explain a single failure.

| Architectural weakness | Failure to look for | How to check |
| --- | --- | --- |
| Duplicated business decisions | Entry points disagree about the same request. | Replay the same facts through each entry point. Compare the decision separately from local feedback. |
| Implicit protocols | One caller omits or repeats a required step. | Trace every success and failure path. Count effects such as notices, writes and releases. |
| Missing identity preservation | A gesture or pending write affects replacement content. | Start on A, recycle its row or replace its source with B, then finish. Check that B is untouched. |
| Incorrect ownership | A late result overwrites newer state. | Start A, commit B, deliver A last and verify B remains current. |
| Temporal coupling | Advancing the clock changes which action completes. | Hold a lookup across expiry. Exercise just before, exactly at and just after the deadline. |
| Business rules embedded in the UI | A policy change requires a mounted screen to test. | Supply explicit data and time to the owner. Keep a separate test of the actual screen and subscription. |
| Incomplete lifecycle handling | Canceled work still publishes an effect. | Cancel before and after acceptance. Verify which effects must stop and which accepted writes must drain. |

A [Settings relock](https://github.com/teng-lin/patina-iptv/pull/969)
exposed a duplicated decision. One writer missed the freshness check.
The [repository](../../crates/iptv-runtime/src/store_service/parental_repo.rs)
now uses `settings_grant_current()` at four enforcement points. Keep all
four checks. Each write can observe a grant that changed since the prompt.

The [Sports recording lookup](https://github.com/teng-lin/patina-iptv/pull/1009)
shows why a shared operation still runs more than once. Each lookup uses
one schedule snapshot to resolve the current row, program and minute.
The post-approval lookup needs a fresh snapshot. Reusing the first result
across the PIN prompt would undo that protection.

## Refactoring scorecard

Use this comparison when changing a decision or operation boundary.
Record the base and candidate commits, the entry points and the behavior
that must stay the same. For a defect, first demonstrate the failure on
the base. A correctness fix can be valuable with unchanged call counts.

| Measure | Compare before and after |
| --- | --- |
| Change propagation | Apply the same small hypothetical rule change to both designs. Count production files, consumer files outside the owner and predicate sites. Report tests, generated records and wiring separately. |
| Caller obligations | List what each caller must collect, order, recheck or pair. Include the longest path and any construction steps. |
| Independent decisions | Count places that can answer the same question differently. Track necessary enforcement points separately. |
| Boundary correctness | List planned and passing cases for normal use, cancellation, expiry, replacement and disposal. Name missing platform evidence. |
| Independent testability | Identify which policy cases run without NSH. Deliberately change the rule and verify the intended tests fail. Exercise real UI wiring separately. |

As a control, change a detail that belongs to one caller, such as the
manual PiP explanation. It should stay local on both designs. Remove both
experimental changes before submitting the implementation.

Compare the same revision of the scanner on both trees. Separate raw
facts interpreted by another owner, ordered calls and cross-feature
dependencies from delegated decisions, commands and construction wiring.
Inspect added dependencies as well as removed ones. Include new states,
public APIs, production lines and repeated I/O where relevant.

- **Adopt** when the named responsibility becomes simpler or independently
  testable, behavior holds and the local control stays local.
- **Hold** when an untested path could change the conclusion, or only the
  totals improved.
- **Narrow or discard** when the change creates a second authority, loses
  a necessary check or adds a fragile ordering requirement. Keep a
  separately proven correctness fix.

For timing failures use the [stability guide](../test-stability.md).
Seed relevant wall times explicitly, including minute and hour rollover,
midnight and both daylight-saving transitions. Keep the monotonic app
clock separate from worker completion. Distinguish a reproduced flake
from a plausible risk found by inspection.

## What changed our judgment

The Chrome experiment compared three local trees based on the scanner
revision `a1c923a41`. These are static source counts from that experiment.
They do not measure runtime cost or describe today's entire tree.

| Measure | Baseline | Capture in views | Also bind on Player |
|---|---:|---:|---:|
| Production playback calls into Chrome | 66 | 49 | 36 |
| Production playback calls into all root features | 606 | 589 | 575 |
| App store and root edges including wiring | 1,876 | 1,872 | 1,862 |
| Chrome public functions / forwarders | 28 / 23 | 27 / 22 | 27 / 22 |
| New required post-construction steps | 0 | 0 | 1 |

The view change delivered the entire public API reduction. Two touch sites
still enter the same workflow through a hook. The broader variant left 13
construction sites and introduced the binding risk described above.
[#978](https://github.com/teng-lin/patina-iptv/pull/978) shipped the view
change. A separate hypothetical theater mode showed why video geometry,
control visibility and watch credit can diverge. Playback owns the sampling
lifetime even when Chrome owns the layout.

In the review of `ecc593e6c`, 34 lateral-call groups met the initial
priority threshold. Reading the targets and callers reduced nine groups to
five proposed changes. The other 25 could stay. A stable display fact or a
complete command can be cheap across a feature boundary. A single duplicated
guard can be costly even with few callers. For example, the combined startup
path could resume over Add Playlist while the other paths checked the wizard
([#983](https://github.com/teng-lin/patina-iptv/pull/983)).

Use the [coupling report](../../tools/ci/coupling-report.py) to find
candidates. Inspect the target and all callers, including imported and
relative calls. Group by business decision before proposing changes. Avoid
a universal workflow engine or one injected callback per raw fact. A move
from Rust to TSX would still leave these policy and lifetime questions.

## What we enforce

| Property | Evidence to require | Enforcement |
|---|---|---|
| Decision ownership | Which sites still interpret the inputs? | Architecture tests for specific, reviewed boundaries |
| Caller obligations | Can a caller omit a step or perform it twice? | Constructors, typed operations and tests through real entry points |
| Change propagation | Which consumers would a new policy input change? | Review the affected files or replay a small rule change |
| Identity and authority | What happens if the target changes or access expires while waiting? | Deterministic negative and positive tests at the owning boundary |
| Total responsibility | Which lookups, forwarders and ordering requirements moved or disappeared? | Review the report alongside the diff and existing architecture limits |

The [decision checks](../../crates/iptv-app/tests/app/architecture/decisions.rs)
run in the existing app architecture suite. They limit raw `channel_block`
reads to the two menu editing functions and assembly of the Cast presentation
restriction to `CastStore::restriction_now`. Each exception allows at most one use.

Replaying the same source checks on historical snapshots gave the following
results. The two menu edits passed throughout, as did the delegated
one-argument Cast queries.

| App source snapshot | Raw playback block reads outside the menu | Cast rule assembled outside the store |
|---|---:|---:|
| Before [#980](https://github.com/teng-lin/patina-iptv/pull/980) at `eba345434` | 12 | 1 |
| After Schedule consolidation at `bdbf57318` | 0 | 1 |
| After [#976](https://github.com/teng-lin/patina-iptv/pull/976) at `1c4452996` | 0 | 0 |

Run the checks from the repository root.

```sh
cargo test --locked -p iptv-app --features test-support --test app -- architecture::decisions::
```

These source checks recognize names and call shapes. They cannot prove that
a differently named predicate is equivalent, resolve every receiver type or
verify authorization at runtime. If a check fails, first look for a decision
that already answers the question. For a genuinely different use, explain
the distinction and add a focused test before changing an exception.

For a new rule, first characterize the actual behavior. For a bug, reproduce
it on the base and pass the same assertion after the fix. Follow the
[test stability guide](../test-stability.md). Add a source limit only when
a check can reject the old mistake and accept a legitimate alternative.
Keep uncertain patterns available for review without blocking every caller.
