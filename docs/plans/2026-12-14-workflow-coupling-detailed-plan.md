# Patina IPTV — Architecture improvement plan

> [Phase 12 results and limitations](2026-12-15-phase-12-campaign-assessment.md) · [Architecture](../architecture.md) · [Stability audit](../test-stability-audit.md)
>
> **15 December 2026.** This is the campaign record. Queue entries and PR states describe their dated checkpoints. Phase 13 was deferred. [Phase 14](#phase-14--test-infrastructure-hardening) is verifying the combined app and native test changes. The initial count of 27 additional probes was later reconciled to 29.

> **Earlier work** — [Phase 7](#12-phase-7--structural-coupling-audit) targets caller obligations. Both [Phase 8 pilots](#pilot-evidence-and-remaining-ownership-findings) merged. The [residual layer audit](#residual-layer-audit) covers 16 candidates. [Decision inventory](#61-group-findings-by-underlying-business-rule) · [Priorities](#62-prioritize-by-demonstrated-cost) · [Measured changes](#71-continue-measuring-structural-coupling)

> **Completed source audits** — [Phase 9 · Store responsibilities](#phase-9--store-responsibility-audit) and [Phase 10 · Platform boundaries](#phase-10--platform-boundaries-and-dependency-inversion) share a [ranked shortlist](#joint-shortlist-from-phases-9-and-10). Behavioral verification continues.

## 1. Executive summary

We reviewed **50 workflows and 129 scenarios**. The 27 additional probes in the first consolidation include two native event questions. §6.1 groups 42 workflows under 21 decision questions and records eight individual findings. The workflow counts overlap. Section 14 preserves the earlier review and assignment history.

**Centralize a repeated decision with the layer that can verify it.** Keep intent, authorization and execution distinct. A single rule can require checks at several moments. A PIN prompt may still belong to the right screen even after the grant expires or the playlist changes.

| Responsibility | Question | Owner |
|---|---|---|
| Capability | Can the operation run in this state? | Portable policy or runtime. Use a pure query in the owning store for window-specific facts. |
| Intent | Which item and outcome did the viewer select? | Feature state captures identity and the intended value before a wait. |
| Authority | Is the grant or reservation still current? | Runtime validates authority at consumption and again at the writer where required. |
| Execution | Can this effect commit against the selected object? | Operation owner and storage enforce identity and ordering at acceptance. |
| Presentation | Should the app redirect, stay silent, show a notice or offer Retry? | App and presentation state choose feedback from the result. |

Frozen master adds eight store and root operation edges and ten calls into root from elsewhere. Correctness work has strengthened validation while structural coupling has grown slightly. **Measure success by how many independent decisions and caller obligations disappear**, alongside the structural counts in §7.1.

---

# 2. What exactly is the problem?

The review identified three distinct problems.

## Problem A — Preserving user intent

Consider this scenario:

1. The user selects a program to record.
2. Patina requests parental authorization.
3. A background refresh replaces the playlist.
4. The user enters the correct PIN.
5. The recording operation resumes.

Several questions must be answered:

- Is this still the same playlist?
- Is this still the same channel?
- Is this still the same program?
- Is the original request still active?
- Is the user still authorized?
- Is the recording still permitted?

The current PRs are addressing these questions through stronger identity, authorization and lifecycle checks.

This is primarily a **correctness problem**.

Even a perfectly encapsulated operation can suffer from it if the implementation fails to preserve the original intent.

## Problem B — Semantic coupling

Suppose we introduce a new casting state in which the receiver is reconnecting.

Which features need to understand that state?

Potentially:

- Picture-in-picture.
- External playback.
- Multiview.
- Fullscreen playback.
- Cast controls.
- Playback recovery.
- Sports playback.

Today, several of these features independently inspect casting conditions.

```rust
cast::is_remote(ui) || cast::is_busy(ui)
```

If the business rule changes, developers must discover every consumer that interprets those conditions.

Missing one creates inconsistent behavior.

This is **semantic coupling**. Multiple components understand the same business policy independently.

## Problem C — Temporal coupling

Some operations require the caller to understand a particular sequence.

For example, switching recording playback may involve:

```text
Prepare new recording
        ↓
Verify current playback ownership
        ↓
Save outgoing playback position
        ↓
Verify request is still current
        ↓
Activate new recording
        ↓
Release previous playback resources
        ↓
Publish new state
```

If the caller invokes these steps in the wrong order, the result can be incorrect.

That knowledge may be distributed across:

- Feature stores.
- Root coordinators.
- Playback modules.
- Runtime operations.
- Platform adapters.

This is **temporal coupling**.

Some ordering is inherently necessary. Our goal is to encapsulate sequences that callers should not have to reconstruct themselves.

---

# 3. What the review changed in our understanding

Initially, I suggested that fragmented operation ownership was the primary root cause and recommended pushing more business logic down from `iptv-app`.

The review team challenged that conclusion.

Several important counterexamples emerged.

| Example | What we learned |
|---|---|
| #954 Recording Stop and shutdown | A concurrency defect can exist entirely within the runtime. |
| #956 Stale player errors | Missing source identity can cause incorrect behavior even with clear ownership. |
| #957 Casting and PiP | Multiple consumers appear to interpret a shared eligibility policy. |
| #959 Custom groups | A valid session can still contain a changed selection. |
| #960 Recording | Multiple screens already converge on one application submission path. |
| #961 Playlist switching | Runtime-local ownership hides supersession from callers. The app's two entry points fire and forget. It took more than one ticket, though: the current head adds *requested* (`switch_ticket`), *committed* (`switch_committed`), `switch_intent` and `generation_owner`. Startup paths disagree on which one to yield to, which causes the open should-fix where combined startup is left blank. Four `Purpose::Switch` imports take neither. |
| #962 Settings | UI lifetime checks are legitimate application responsibilities. |
| #963 Multiview | Different destinations genuinely require different admission and cancellation conditions. |
| #965 Scheduler refresh | One fix needs four kinds of freshness: the services epoch, per-source incarnation, an unversioned foreground flag, and pending-visibility semantics where a disable vetoes but an enable never authorizes. Rechecking foreground after an await is necessary; `!stored.enabled` next to `due()` is real duplication. |
| #966 VOD details retry | Reuses the incarnation-in-snapshot check of #958–#960. The advisory preflight is copied at two sites, and each copy needs the same `accepts_reply(generation)` re-check after the await. Treating "no incarnation" as "replaced" turned transient errors into a lost Retry. |
| #967 Native track reports | The source token now flows mpv → app for `tracks`. The token is still optional: Android's `tracks` event and mpv's `format`/`size` are untagged and silently accepted. The fix is a per-boundary rule that source-scoped events must carry the token, not a universal token. |
| #968 Import shutdown | Shutdown needs cancellation *and* waiting until workers have released resources, which is resource lifetime, not freshness. Every `submit_import` caller must call `track_import_cancel` first, a caller obligation repeated at three sites with nothing enforcing it. |
| #955 VPN settings (feature) | Adds five async user actions guarded by `vpn_version`, a new counter that is also the redraw trigger. That double role causes a blocker: any arrow key kills the phone handoff. It is a second freshness mechanism inside Settings next to #962's `session_epoch`, and the two PRs conflict in the logic. |

Across the open PRs, every fix stayed inside an existing owner, and none needed a cross-layer migration. The repeated cost is **caller obligations that nothing enforces**: tag the event, register the cancel, re-check the generation after the preflight, bump the right counter. Duplicated business rules are the smaller cost.

The important conclusion is that **moving code into a lower layer is useful only when it reduces duplicated business knowledge, prevents an invalid operation or encapsulates a necessary protocol.**

Moving a function between crates can leave the original coupling completely intact.

---

# 4. The target architecture

I still support a thinner application layer and stronger domain and runtime responsibilities.

However, we should organize the architecture around the ownership of decisions.

```text
┌──────────────────────────────────────────────────┐
│                     iptv-app                     │
│                                                  │
│ Views · Input · Navigation · Dialogs              │
│ Window lifecycle · Platform integration          │
└────────────────────────┬─────────────────────────┘
                         │
             User intent │ Visible state
                         │
┌────────────────────────┴─────────────────────────┐
│                 iptv-presentation                │
│                                                  │
│ Focus · Selection · Screen state                 │
│ Available actions · Presentation decisions       │
└──────────────────────────────────────────────────┘

┌──────────────────────────────────────────────────┐
│                   iptv-runtime                   │
│                                                  │
│ Business operations · Authorization              │
│ Concurrency · Cancellation · Resource ownership  │
│ Operation lifecycle · Final admission            │
└────────────────────────┬─────────────────────────┘
                         │
              ┌──────────┴──────────┐
              ▼                     ▼
┌────────────────────────┐ ┌────────────────────────┐
│       iptv-core        │ │     Infrastructure     │
│                        │ │                        │
│ Domain rules           │ │ SQLite                 │
│ Identity               │ │ Network                │
│ Validation             │ │ Player adapters        │
│ Deterministic policies │ │ Platform services      │
└────────────────────────┘ └────────────────────────┘
```

This is a conceptual responsibility diagram. It does not prescribe a new dependency graph or require new crates.

## How to decide where code belongs

| Question | Preferred owner |
|---|---|
| What did the user select? | Presentation and application capture identity |
| Is the selected program still valid? | Core policy and runtime verification |
| Which recording duration should apply? | Core |
| Is sufficient recording capacity available? | Runtime |
| Is parental authorization required? | Domain policy and runtime |
| How should the PIN dialog appear? | Application |
| Is the original dialog still active? | Presentation or application |
| Is the authorization still valid at execution? | Runtime |
| Is the original playlist still present at write time? | Runtime and storage |
| Which control should receive focus? | Presentation |
| Can a particular platform open a PiP window? | Platform capability and application |
| Can playback ownership transfer safely? | Runtime and relevant host adapter |

The objective is to ensure that every meaningful decision has an identifiable owner. The app calls presentation and runtime directly where appropriate. Runtime defines the platform operations it needs, and the host supplies implementations at startup.

---

# 5. Phase 1 — Complete the remaining workflow audit

**This is what we should do immediately.**

We have approximately 120 workflows remaining, according to the previous inventory estimate. We should continue the existing audit and fix initiative.

The audit is valuable for two reasons:

- It identifies real user-visible defects.
- It provides the regression protection and architectural evidence needed for future refactoring.

## 5.1 Continue the existing agent assignments

I would retain the current agent structure.

| Agent | Primary responsibility | Additional architectural observations |
|---|---|---|
| p12 | Coordination and independent review | Cross-feature patterns and architectural consolidation |
| p15 | Playlists, guide, import, sync and data | Identity, transactions, asynchronous sequencing |
| p16 | Casting, external playback and PiP | Shared playback eligibility and ownership |
| p17 | Live playback, multiview and recovery | Admission, cancellation and resource lifecycle |
| p18 | Settings, organization and parental flows | Authorization, session lifetime and deferred mutations |
| p19 | Recordings, VOD and autoplay | Recording policy, playback handoff and operation boundaries |

These are the existing areas of specialization. P12 should continue allocating uncovered workflows according to the actual inventory.

## 5.2 Add an architectural observation to each relevant workflow

Every agent should answer a small set of additional questions during the existing audit.

| Question | Purpose |
|---|---|
| Where is the business rule implemented? | Identify ownership |
| Who else implements the same rule? | Detect semantic duplication |
| What must the caller know before invoking the operation? | Detect hidden contracts |
| Which calls must happen in a specific order? | Detect temporal coupling |
| What identity survives an asynchronous wait? | Detect stale-action risks |
| Who makes the final acceptance decision? | Establish authority |
| Can this rule be tested independently of NSH? | Measure portability |
| Would another entry point have to reproduce this logic? | Measure reuse potential |

This should be a lightweight addition to the existing audit reports.

We do not need a separate architectural PR for each observation.

## 5.3 Example workflow evidence

For example, a recording workflow could produce an entry like this.

| Field | Observation |
|---|---|
| Workflow | Record Now from program details |
| Selected identity | Playlist incarnation, channel and airing |
| Asynchronous boundary | Parental authorization |
| Application responsibilities | Resolve selection, check availability, request PIN, submit recording |
| Runtime responsibilities | Admission, capacity and authorization |
| Storage responsibilities | Atomic verification and insertion |
| Potential coupling | Application supplies both original selection and adjusted request |
| Existing reuse | Multiple screens share the same recording store |
| Confirmed defect | Original playlist replacement during PIN, addressed by #960 |
| Architectural hypothesis | A typed recording command might eliminate inconsistent request assembly |
| Recommendation | Measure before extracting |

The distinction between a confirmed defect and an architectural hypothesis is important.

## 5.4 Continue fixing confirmed defects

Agents should continue fixing:

- Incorrect content selection.
- Stale callbacks.
- Authorization errors.
- Lost or duplicated operations.
- Incorrect cancellation.
- Resource leaks.
- Incorrect playback restoration.
- Race conditions.
- Confirmed flaky tests.

If a small architectural change naturally eliminates a confirmed defect, they should make it.

They should defer speculative broad refactoring.

### Phase 1 exit criteria

- Every remaining workflow has an accountable owner.
- Every workflow has a documented audit result.
- Confirmed defects are fixed or explicitly tracked.
- Confirmed flaky tests have reproducible evidence.
- Architectural observations are collected.
- Related PRs are integrated and verified.

---

# 6. Phase 2 — Consolidate the architectural findings

Once the workflow audit has sufficient coverage, p12 should consolidate the findings.

This is where we move from individual observations to architectural conclusions.

## 6.1 Group findings by underlying business rule

### Consolidated findings · 14 December 2026

The first pass covers **50 workflow families**. The tables below group the evidence by decision.

We found **21 decision questions across 42 workflows**. The remaining 8 have individual findings below. These are overlapping sets of observed participants. A question may involve several policies, and a workflow may appear in several rows. The counts measure reach, not defects or opportunities to merge code. The 129 original scenarios and 27 additional checks are separate units.

**The strongest distinction is between an operation being available and this particular request still being allowed to use it.** After a PIN or asynchronous wait, the app knows whether the user still wants the action. Runtime knows whether the grant and reservation remain valid. The writer knows whether the selected object is still the same object. Keep these checks at their respective boundaries. Share the repeated decision inside each owner.

| Question | Workflows | IDs | Finding | Implication |
|---|---:|---|---|---|
| Does casting exclude local playback? | 7 | W15, W16, W19, W24, W25, W27, W33 | Repeated predicate | Five inline eligibility checks plus existing guard calls across seven outcomes. Keep feedback and redirects in the caller. Stop uses the same facts for routing in W17/W21. |
| Which surface receives the action? | 5 | W14, W16, W17, W21, W23 | Routing | Main Live can redirect to a receiver. Replay and auxiliary windows stay local. Pending cast can capture Stop. Keep reservation and dispatch consistent. |
| Which receiver owns a transfer? | 5 | W19, W20, W21, W22, W49 | Shared steps | Discovery, external handoff, remote replacement, return and backgrounding have distinct recovery. Share stop and authority transfer where the destination takes over. |
| Can the incumbent be retired? | 8 | W14, W15, W19, W21, W22, W23, W25, W33 | Ordering | Prepare, validate and adopt. Preserve the incumbent on rejection where possible. Sports reserves provisionally. Recording keeps checkpoint authority until adoption. |
| Does this event belong to this session? | 9 | W16, W17, W18, W23, W24, W25, W27, W33, W49 | Partial coverage | Check source and session at publication. #956 covers mpv State/Error. #967 adds mpv Tracks on desktop, iOS and iPadOS. Untagged native events remain a gap. |
| When does play earn credit? | 7 | W14, W15, W16, W25, W27, W33, W42 | Shared operation | Use playback selection and checkpoint ownership. Main tune may count at start, verified Sports at Ready. Replay and tiles have different credit rules. |
| Which recording did the viewer approve? | 1 | W28 | Shared operation | Guide, Sports, Details and play bar converge on one request builder. Preserve airing versus channel intent, the original deadline and writer validation. |
| Who may end a capture? | 7 | W28, W29, W30, W31, W32, W49, W50 | Distinct effects | Pending Cancel loses to claim. Explicit Stop terminates. Host-owned recording can survive app teardown. Recovery reconciles completion evidence. |
| Does the PIN prompt still own the request? | 13 | W14, W15, W16, W23, W25, W26, W27, W28, W33, W41, W44, W45, W46 | Shared operation | Two completion paths share one gate. The caller must validate the original selection and screen. W43 manages credentials separately. |
| Is the original screen still active? | 4 | W41, W44, W45, W46 | Repeated bookkeeping | Group edits compare original members and destination. #962 checks Settings lifetime and retains the intended VPN value. A common counter alone cannot validate either target. |
| Can the writer still use this Settings grant? | 7 | W03, W04, W05, W08, W11, W41, W44 | Divergent predicate | Four comparisons in ParentalRepo. Only the group check omits the settings epoch. Settings-only relock reproduced a stale removal. The local fix passed held-writer tests and exemption controls. |
| Is this still the selected playlist at write time? | 7 | W04, W05, W06, W07, W08, W28, W41 | Shared invariant | Seven SQLite sites in W05–07 and W41 use one incarnation helper. Rename/delete, guide repair and recording preserve their own transactional failure semantics. |
| May a retry use the current source? | 2 | W26, W27 | Local consolidation | In #966 two Details paths use one advisory preflight. Retry stays pinned. Fresh selection may adopt replacement. Distinguish unavailable identity, transient error and mismatch. |
| Which playlist choice wins? | 3 | W01, W02, W04 | Ordering | In #961 request order retires pending choices. Only a committed transition displaces startup. A fallback cannot cancel a later explicit choice. |
| May this import publish the browser? | 4 | W01, W03, W04, W05 | Ordering | Verify generation at publication even for the same source. A stored selection does not prove that the browser loaded. |
| May this refresh still run? | 3 | W04, W05, W49 | Ordering | In #965 recheck stored cadence, incarnation, foreground and pending disable after the read. A pending enable cannot override durable state. |
| Does a reply still own the view? | 4 | W03, W26, W34, W35 | Distinct lifetimes | Form revision, Details request, user focus and search data version expire independently. Keep these predicates with the feature. |
| Is this still the same library? | 9 | W01, W02, W03, W05, W06, W08, W10, W11, W12 | Shared invariant | Retire old service work across replacement. Check storage lifetime separately from playlist identity and browser publication. |
| Which writes survive Clear? | 3 | W36, W42, W50 | Distinct effects | Order viewing history writes around Clear. Invalidate stale search copies across windows. Preserve later writes. |
| Which accepted writes must drain? | 5 | W27, W33, W40, W42, W50 | Shared operation | Close admission and flush accepted writes before retiring storage. Verify persisted results by reopening. |
| Which imports must stop on shutdown? | 4 | W03, W05, W06, W50 | Local consolidation | In #968 three runtime submitters delegate cancellation tracking to submission. A deadline failure must remain observable. |

**Other workflows reviewed individually.** These did not justify another cross-workflow operation in this pass. Their local duplication and test options remain visible in the map.

- **W09 · Export a backup** — Check whether all export entries need the same PIN policy. Compare `root/backup.rs:8–42` and `BackupStore::export`.
- **W13 · Check for and install an update** — Compare ABI and version eligibility in `host/updates/package.rs` and `selection.rs` before unifying platform checks.
- **W37 · Browse fixtures and scores** — Sports panel construction already reuses parental content filters.
- **W38 · Personalize teams and preferred coverage** — Two callers check `organization_pending` in `options.rs:196` and `panel.rs:1677`. Consider enforcing it in `save_organization`.
- **W39 · Set and receive game reminders** — One edit and refresh pipeline serves reminders.
- **W43 · Manage or recover a PIN** — Verify dismissal during change or recovery before altering commit semantics in `stores/parental.rs:1042–1080`.
- **W47 · Customize and use input controls** — The remote editor and physical key tracker have separate responsibilities.
- **W48 · Inspect and export diagnostics** — One diagnostics toggle and redacted export path serve this workflow.

### What the counts change

1. **Playback eligibility (§8).** Six inline uses of `remote || busy` outside CastStore include five eligibility checks and one Stop routing check. Seven callers use the notifying guard, including two overlaps. That gives **11 caller locations** across **nine outcomes**, seven for eligibility and two for Stop. The store also implements the comparison. Test a pure query with all four flag combinations. Keep silent suppression, toast, fallback and Stop routing distinct. Sports also checks the runtime receiver. Busy without an admitted target is normal. A target with both UI flags clear needs a controlled test.

   The 11 locations count only checks that read both flags. Five more read just one:

   - remote only: `playback/multiview.rs:113`, `playback/player.rs:1050` (replay), `playback/player_keys.rs:212`;
   - busy only: `root/live_tune.rs:582`, which has its own "Wait for the current cast request to finish." toast, and `root/sports_tune.rs:978`.

   These are where a policy change is most likely to drift. Before the experiment, decide which of them apply the same rule, and include those in the before and after counts. Document the rest as deliberate exceptions.

   **Source review on `20fa5e423`.** Keep the five single-flag reads outside the repeated two-flag predicate count. The multiview offer reports an active receiver, replay checks whether local content ended, and Stop cancels pending work before deciding whether to stop a receiver. Live gives a pending request a distinct message. Sports suppresses a pending request before checking the runtime receiver and the notifying guard. The latter two paths already have a separate two-flag guard. Treat busy-only multiview availability as a product question. Test that state before changing it. Count any deliberate behavior change separately from removing duplication.

2. **Settings authority.** Four comparisons in `store_service/parental_repo.rs` at 280, 346, 372 and 396 have drifted. Three compare global epoch, settings epoch and grant expiry. W41 omits the settings epoch for three writes through `catalog_repo.rs:663,681,695`. A deterministic held-writer test reproduced the defect on `20fa5e423`. The queued removal returned success after a Settings-only relock. This first failure stops the test before move-out and delete are asserted. Both share the divergent guard. The candidate uses `Snapshot::settings_grant_current()` for all four comparisons and preserves the individual exemptions. See §6.2 for the acceptance tests.
3. **Recording (§9).** The same operation serves all W28 entries. At selection preserve the original airing or channel and fallback window. At approval advance the start without extending the window. At acceptance verify the source, selected program and current authority. A URL and two times suffice for capture after acceptance. Retain one request builder and the existing admission operation.
4. **Async completion.** The owner may lose a race for different reasons. A failed playlist request leaves startup eligible. A superseded browser cannot publish. A VOD Retry follows its original playlist while a fresh selection can follow a replacement. A generic generation check would conflate these cases.

### Review changes since the initial inventory

Baseline is master `20fa5e423`. Candidate references below identify the code examined, including local review heads. They do not indicate merge or device verification. Section 14 records the original review.

| Candidate | What changed or remains open |
|---|---|
| #961 `1e456183d` | Reviewed the four Switch imports. Fallback paths mark a committed transition without issuing a new explicit request. Check failed switch during combined startup and later explicit selection during join. |
| #962 `0a37bd749` and #955 | Settings session and captured toggle intent are guarded in #962. Keep #955 downstream. Compare invalidation events before sharing any counter with group editing or phone handoff. |
| #965 `1d05cb5ae` | Recheck durable schedule eligibility. Separate three regression cases from two passing guards. |
| #966 `388e01a14` | Two Retry paths share one ownership recheck. Cold series reads register before the first wait. Transient failures retain Retry when identity is known. |
| #967 `4d2a1b68f` | The shared mpv emitter tags Tracks on desktop, iOS and iPadOS. Android tracks and mpv format/size remain untagged. No device conclusion. |
| #968 `74a82f35e` | Three production submission sites delegate cancellation registration. A held real import exercises shutdown. A worker can still exceed the deadline. |

The six candidate heads above form the isolated combination measured in §7.1. The subsequent W41 change is outside that snapshot.

## 6.2 Prioritize by demonstrated cost

### Recommended order

| Order | Decision and rationale | Evidence required to close |
|---|---|---|
| 1 · Fix now | **W41 Settings grant freshness.** Four implementations have drifted. A queued write succeeded after relock. p18 owns [#969](https://github.com/teng-lin/patina-iptv/pull/969). | Four comparisons now use one predicate locally. The writer regression and controls passed. Retain every check at the point of use through review and integration. |
| 2 · Finish integration | **Keep operation-specific ownership.** Playlist selection, VOD Retry and import shutdown have different completion rules. Keep the fixes in their existing owners. | #961 must keep startup usable after a failed switch. #966 must preserve transient Retry and refuse a replaced source. #968 must track every submitted import and report a drain timeout. Review the final heads and rerun merged checks. |
| 3 · Verify native delivery | **Source identity on delayed media events.** #967 accepts tagged Tracks. Android still emits untagged Tracks. mpv Format and Size remain separate questions. | Hold A’s report across B’s publication at real ingress. Verify stale rejection and current B updates. Distinguish synthetic evidence from device delivery. |
| 4 · First architecture experiment | **Playback eligibility (§8).** One comparison is repeated because the existing query also posts a notice. | Give the owning store one pure decision. Exercise all four remote/busy combinations and preserve silent paths, fallback, messages, Sports receiver checks and Stop routing. Count independent comparisons before and after. |
| 5 · Defer | **Session counters, universal workflow machinery and UI migration.** Similar counters expire on different events. W28 already has one recording assembler. | Reopen only with an example of duplicated policy or a change that requires coordinated edits. A second independent viewer-side assembler would reopen §9. |

**W41 reproduction.** In `crates/iptv-runtime/tests/it/parental_access.rs`, `settings_only_relock_rejects_queued_blocked_custom_group_edits_at_writer` holds the writer, queues edits under a valid grant, relocks Settings alone and releases the writer. A full parental lock would also change the global epoch and conceal the difference. The first baseline assertion observed `Ok(())` on removal. **The local fix passed with the same ordering at 0 and 50 ms boundary delay.** All three commands returned the Settings-locked error. The blocked member stayed in the original group, the destination stayed empty, and the unblocked removal persisted. A fresh grant allowed all three operations. The candidate replaces four comparisons with one runtime predicate while preserving policy, no-credential, unchanged-import and unblocked-group exceptions. The Settings fix merged in #969 at `e00be8885`.

**Native evidence boundary.** The portable publication test accepts a missing token on the current session. That establishes fallback behavior. It does not demonstrate an Android callback arriving late. At #967 `4d2a1b68f`, `root/player.rs:343` already checks the optional Tracks token. The Headless chooser test in `cov_data_player.rs:515–588` rejects a tagged retired report but accepts an untagged one. Android Media3 still sends untagged lists. Verify source identity at emission. The shared mpv emitter also runs on iOS and iPadOS through `host/native.rs:478–484`. Compilation and emulator checks do not establish physical playback behavior.

### Criteria for subsequent changes

| Criterion | High priority when |
|---|---|
| Correctness impact | An incorrect operation can change or lose user data |
| Repetition | Multiple independent implementations exist |
| Change propagation | A policy change requires edits across multiple features |
| Temporal complexity | Several ordered calls must be invoked correctly |
| Testing difficulty | Business rules require full application integration tests |
| Expected reuse | New features will need the same capability |
| Migration risk | A small, reversible improvement is available |

The highest priority should go to repeated rules that have already caused real defects.

---

# 7. Phase 3 — Establish the architectural baseline

This is essential. Otherwise, we may spend weeks restructuring the application and have no objective way to determine whether it improved.

Patina already has architecture inventories and coupling measurements. We should retain those and supplement them.

## 7.1 Continue measuring structural coupling

### First combined measurement

The repository coupling report compares `7c8a551b2` before #953 with local integration commit `d868408c4`. It contains master `20fa5e423` plus the six §6.1 candidates. These figures describe the batch. They cannot be attributed to #953 alone.

| Measure | Before | Combined | Change |
|---|---:|---:|---:|
| Scanned crossings | 1,517 | 1,519 | +2 |
| Store and root operation edges | 1,866 | 1,875 | +9 |
| Calls into root from outside root | 1,236 | 1,246 | +10 |
| Owner parameters | 1,032 | 1,034 | +2 |
| Public root functions | 587 | 589 | +2 |
| Root forwarders | 343 | 344 | +1 |
| Root-to-root calls | 617 | 617 | 0 |
| Lateral import pairs | 15 | 15 | 0 |
| Ambient runtime, schedule and settings calls | 321 | 321 | 0 |

The ten additional root calls are in playback. The new public functions are in cast and multiview. Review whether a new playback caller can use the eligibility decision without learning the same combination of flags. A smaller API that forces each caller to reconstruct the rule would defeat the purpose.

**Verification on Linux.** **2,891 tests passed, 14 were ignored and none failed** on the isolated candidate. Runtime passed 880, SQLite passed 265, and the app passed 708 unit and 1,038 integration tests. Adding #969 at `984b03819` produced `10c88184a`. Its 18 parental, architecture and shell checks passed at both 0 and 50 ms and are excluded from the total. The affected app run passed 404 unit and 381 integration tests including architecture and catalog. All 19 playlist lifecycle tests passed both normally and at 50 ms boundary delay. These repeated and focused checks overlap the broader suites. Re-run on merged master and retain separate device evidence.

### Frozen master measurement · 14 December 2026

Use `a20580fae7f015993d3edf5e7cfe5940a93b04d8` for both sides of the pilot. Run `tools/ci/coupling-report.py` against `7c8a551b2` to reproduce the historical comparison. Compare the pilot directly with the frozen commit and repeat against updated master before adoption if it moves.

| Measure | Frozen master | Change since pre-#953 |
|---|---:|---:|
| Scanned crossings | 1,519 | +2 |
| Store and root operation edges | 1,874 | +8 |
| Calls into root from outside root | 1,246 | +10 |
| Owner parameters | 1,034 | +2 |
| Public root functions / forwarders | 589 / 344 | +2 / +1 |
| Root-to-root calls / lateral import pairs / ambient calls | 617 / 15 / 321 | All unchanged |

The historical integration and frozen master differ by one operation edge among these measures. The scanner counts source relationships. It cannot establish policy equivalence or attribute the batch to #953. The Linux results above belong to the historical candidate. A separate integration at `4ae57d10c` failed a single-startup playlist switch test. That result remains separate from this static baseline.

### Measures to retain

- Cross-feature imports.
- Root-to-root calls.
- Store and root operation edges.
- Ambient runtime access.
- Platform dependencies.
- Number of public feature operations.

These measurements help identify structural changes.

However, they do not capture all of the costs we care about.

### Categories of structural coupling

The scanner's totals treat every edge alike. Edges are not equally costly. A raw read of another owner's flags spreads a rule; a named question to that owner keeps the rule in one place. Both count as one edge. Classify each crossing by what it carries, then judge a change by category.

| # | Category | What crosses | Example | Cost | Treatment |
|---|---|---|---|---|---|
| 1 | Raw fact read | Another owner's internal state, which the caller interprets | `is_remote(ui) \|\| is_busy(ui)` in PiP | Semantic coupling: every reader re-derives the rule | Ratchet toward zero for decisions. Rendering reads are allowed |
| 2 | Protocol | Calls that must happen together or in order | Restriction query, then `notify_local_blocked`; register cancel, then `submit_import` | Temporal coupling: a forgotten step is a silent bug | Replace with one combined operation |
| 3 | Lateral feature call | One feature's root calling another feature's root | `root/live_tune.rs` → `root::cast::*` | Changes spread sideways; cycles | Inject a hook, or use the owner's narrow API |
| 4 | Ambient access | `runtime()`, `settings::`, statics | Existing ratchets | Hidden dependency; hard to test | Keep at zero in converted trees |
| 5 | Forwarder | A root function that only looks up a store and forwards | `root::cast::is_busy` | Cheap alone, but inflates every count; marks a lookup that could be injected | Ratchet down through injection at composition |
| 6 | Variant duplication | The same decision exposed twice | `local_playback_restriction` and `_untracked` | Doubles the surface; callers must pick correctly | Callers wrap `untracked` themselves |
| 7 | Delegated decision | A named policy question asked of its owner | `local_playback_restriction(ui)` | One narrow edge per caller; the rule stays with the owner | Healthy: hold flat |
| 8 | Delegated command | One call that performs a whole owner-validated effect | `schedule_capture` | Healthy when one call does the whole job | Healthy |
| 9 | Wiring | Builders passing hooks and owners at construction | `build_settings_store` | One edge per window build; this is how injection looks | Do not count against a change |
| 10 | Type import | A shared value type | `LocalPlaybackRestriction` | Close to free | Ignore |

**Four groups.** By treatment, the ten categories fall into four groups:

| Group | Categories | Treatment |
|---|---|---|
| Harmful | 1 raw fact read, 2 protocol, 3 lateral feature call | Drive to zero; each is a defect waiting to happen |
| Overhead | 4 ambient access, 5 forwarder, 6 variant duplication | Ratchet down; cheap alone, costly in bulk |
| Healthy | 7 delegated decision, 8 delegated command | Hold flat; this is what good coupling looks like |
| Free | 9 wiring, 10 type import | Ignore |

**Reading rule.** A structural increase is acceptable only when categories 1–3 fall and the remaining growth is in categories 7–10. A change that lowers the total but adds protocols (category 2) has made things worse.

**Mapping to today's records.** `root-functions.tsv` already labels functions entry-point, builder-or-workflow, feature-operation or forwarder. Splitting feature-operation into *fact*, *decision* and *command* lets each row of `store-root-operation-edges.tsv` inherit its category from the function it calls. Protocols and lateral calls need the additional detection described in Phase 7.

## 7.2 Introduce behavioral coupling measurements

| Metric | Definition |
|---|---|
| Independent policy decisions | Number of places separately encoding the same business rule |
| Caller obligations | Number of decisions or ordered steps a caller must perform correctly |
| Change propagation | Number of production modules requiring modification for one policy change |
| Recheck points | Number of asynchronous boundaries requiring validity verification |
| Invalid combinations | Number of inconsistent operations the API allows callers to construct |
| Independent testability | Whether the rule can be tested without the application framework |
| Adapter complexity | Additional callbacks, state, allocations and translation needed |
| Regression impact | Previously working behaviors affected by a change |

We should keep necessary lifecycle rechecks separate from duplicated policy decisions.

For example, checking authorization before an operation and checking it again at the writer may be necessary. Reducing that count could make the application less safe.

### Casting baseline on `a20580fae`

| Metric | Finding |
|---|---|
| Independent decisions | Seven places evaluate both flags. **Six decide eligibility** (store, two PiP, two external, one multiview). The seventh routes Stop and stays separate. Count the five single-flag reads in §6.1 separately. |
| Caller obligations | Four kinds of choice across callers. Choose reactive or untracked access, avoid unwanted notices, check the runtime receiver where needed and select a response. |
| Change propagation | §7.3 estimates edits by unique production file. Count the actual experimental diffs separately. |
| Recheck points | Preserve 15 static check sites across three flows. Branches and callbacks mean a single execution can visit fewer. |
| Invalid combinations | Three risks to test are accidental notices from queries, divergence between repeated predicates and disagreement between store flags and the runtime receiver. These are inspection findings. |
| Independent testability | The current store requires an NSH owner. Exercise the extracted rule with plain values and verify subscriptions separately in the app. |
| Adapter complexity | Three root forwarders expose the flags and notifying guard. Record new forwarders, callbacks, allocations and any synchronized state. |
| Regression impact | Current behavior includes silence, fallback, refusal and distinct notices. See §8 for matched checks and remaining gaps. |

**Corrected inventory after #974 review.** The 15 validity checks cover 11 external, two sports and two recording sites. The 11 caller locations in §6.1 measure a different property. On `a20580fae`, `playback/external_player.rs:178,422,438,444,456,481,489,499,513,531,537` includes restoration through line 571. The first count missed the restoration check and the three late checks at 513, 531 and 537. Sports checks at `root/sports_tune.rs:746,1061`. Recording checks at `root/recordings.rs:220` and `playback/player.rs:1233`. Separately retain live admission at `root/live_tune.rs:582,588` and receiver routing at line 929.

## 7.3 Use the next-change experiment

This is arguably the most important measurement.

Take an architectural proposal and ask:

> How difficult is the next independent business requirement to implement?

Compare the existing implementation and the proposed implementation under the same requirement.

### Matched next-change results

Each trial started from the original design at `a20580fae` or the behavior-preserving candidate at `38b3a8c0f`. Count production Rust files separately from tests, catalogs and architecture inventories.

| Trial | Original | Candidate | Evidence |
|---|---:|---:|---|
| A · Allow connection attempts while blocking remote sessions and other busy operations | 7 Rust files, 4 consumers | 3 Rust files, 0 consumers | Measured diffs `b9b114042` and `590316da0` |
| A · Predicate sites edited | 7 | 1 | Includes the original sports busy check |
| A · Include the earlier live and catch-up guard | 8 Rust files, 5 consumers | 4 Rust files, 1 consumer | Estimate only, adds one file on each side |
| B · Change manual PiP explanation | 1 Rust file and 1 catalog row | Same | Measured diffs `0a62b920b` and `87e6cb283` |

Both A trials left `root/live_tune.rs:582` in place. It rejects Live and CatchUp while busy before line 588 can run. The zero-consumer result applies only to the measured core. Both trials distinguished AirPlay from pairing removal by refining the existing connection state. Both raised the cast public-function allowance from 47 to 48 in the temporary diff. Neither change belongs in the production candidate.

Verification commits for A were `d8aede017` and `6be4cd1b5`, and for B were `6afc6e308` and `c8f0ac444`. Both designs passed focused trial checks, including A at 50 ms boundary delay. B required no shared-owner or external-player edits.

---

# 8. Phase 4 — Experiment A: Playback eligibility

## Phase 4 results and PR recommendation

**Recommend a draft PR. Hold adoption.** Six implementations of the two-flag eligibility rule became one pure function in `iptv-presentation/src/cast.rs`. The app reads both signals for reactive use, provides an untracked query for actions and posts notices explicitly. Stop routing stays independent. The candidate adds no synchronized state.

**Cost.** The initial candidate touches 14 files including tests and inventories. The structural scan found one more crossing, three more store/root edges, two more public root functions, one more forwarder and three more root-to-root calls. Playback made four fewer calls into root. Sports still reads busy to keep remote-plus-busy silent. Preserve this feedback distinction and the runtime receiver check.

**Cost by category (§7.1).** The +3 store/root edges are the net of 11 edges removed and 14 added. This is a hand classification of the inventory diff `a20580fae..38b3a8c0f`, not a scanner result.

| Category | Removed | Added | Net |
|---|---:|---:|---:|
| 1 · Raw fact reads (`is_remote`, `is_busy`) | 5 | 0 | **−5** |
| 2 · Side-effecting predicate (`local_blocked`) | 6 | 0 | −6 |
| 2 · New query-then-notify pairs | 0 | 5 | **+5** |
| 6 · Tracked and untracked variants (PiP) | 0 | 1 | +1 |
| 7 · Delegated decision | 0 | 7 | +7 |
| 10 · Type import | 0 | 1 | +1 |
| **Total** | **11** | **14** | **+3** |

The gain is real: five raw fact reads are gone. The protocol category barely moved, though, because splitting `local_blocked` into a query and `notify_local_blocked` left five callers responsible for pairing them. Those are the external player, `player.rs`, live tune, recordings and Sports. The +3 root-to-root calls are the three pairs in `root/`, which are also lateral calls (category 3). The candidate's own test rebuilds the reactive query inline and never calls `root::cast::local_playback_restriction`, the app function whose comment promises it reads both flags.

So the measured result is narrower than "behavioral coupling decreased substantially". Change propagation for the shared rule fell, from 7 predicate sites to 1 and from 4 consumers to 0–1. Caller obligations did not fall, because the notice moved out to five callers. Structural coupling rose slightly.

**Independent verification.** All four shared tests from `d700c0d39` passed unchanged. The presentation cast suite passed 3/3, architecture and catalog 104/104, casting 87/87 and PiP 2/2. The corrected §7.2 inventory covers 15 sites. Archive external playback passed 4/6. The same two fake-VLC tests produced empty player event logs on the baseline with characterization tests. The cause remains unconfirmed.

### Revised playback candidate

**14 December 2026 · `2c1552e3f` → `def37640a` on `refactor/cast-playback-eligibility`.** This is a new comparison. Keep the original 25 changed edges above as the §12.1 classifier fixture. The updated branch replaces the five caller-managed query-and-notify pairs with `refuse_local_playback(ui)`. Silent paths and custom feedback use the pure query. The reactive test now calls the app query. Neither temporary trial ships.

| Structural measure | Current base | Revised candidate | Change |
|---|---:|---:|---:|
| Distinct store/root operation edges | 1,879 | 1,876 | −3 |
| Playback calls into root | 654 | 648 | −6 |
| Playback calls into cast, included above | 23 | 17 | −6 |
| All scanned crossings | 1,519 | 1,519 | 0 |
| Root-to-root calls | 617 | 617 | 0 |
| Public root functions | 589 | 590 | +1 |
| Root forwarders | 344 | 345 | +1 |
| Owner parameters | 1,034 | 1,035 | +1 |

Reproduce the totals with `python3 tools/ci/coupling-report.py --base 2c1552e3f --head def37640a --scan-output target/proof/fresh-scan`. The category breakdown comes from reviewing `store-root-operation-edges.tsv`. Five raw reads and six notifying guard edges disappear. Three decision edges and five refusal commands replace them. The three lateral replacements overlap these counts. No new caller protocol, query variant or wiring appears. The forwarder increase includes reclassifying `is_busy`. The CastStore allowance stays at 47.

**What changed for callers.** One command now both rejects and explains a standard refusal. Sports still checks busy and the runtime receiver for silent rejection. Live and CatchUp still share the earlier busy guard. Do not attribute the original Test A zero-consumer result to this revision. Replay A on this shape before measuring the effect of injection.

**Verification.** The PR owner ran all six Linux archive external tests on both commits at normal timing and 50 ms boundary delay. All four runs passed without changing timeouts, mocks or retries. The earlier failures remain unexplained. No flake fix is claimed.

**[PR #974](https://github.com/teng-lin/patina-iptv/pull/974) at `c3a1ddf1b`.** Two native reviewers, Claude and agy cleared the head after test improvements to archive notice counts and independent multiview subscriptions. The PR owner reported 880 portable tests, 41 app unit tests and 199 combined architecture, catalog and playback checks passing. Android API 36 tablet and TV emulators passed synthetic playback, resume and recovery. The TV rerun followed a fixture server exit. Native PiP passed on the tablet emulator and was unsupported on the TV profile. Android Cast instrumentation passed. Full CI was authorized for this head. Physical Chromecast and AirPlay receiver playback remain unverified. Hold adoption pending the remaining gates.

**Draft scope and gates**

0. Replace each query-then-notify pair with one clearly named action, for example `root::cast::refuse_local_playback(ui) -> bool`, which queries untracked and posts the notice. Silent callers (automatic PiP, multiview, the external fallback) keep the pure query. Drop the tracked/untracked pair where callers can wrap `untracked` themselves. Test the real app query, not an inline copy. By the edge list this should take the pilot to about −3 edges, with no new protocols; rerun the scan to confirm.
1. Start from current master and carry only the behavior-preserving change plus the four shared regression tests. Exclude the retired guard test and both disposable trials. A merge simulation against `2c1552e3f` was clean. Two architecture inventories changed upstream, so rerun quick checks, architecture, catalog and affected tests on the actual branch before opening the draft.
2. Investigate `fullscreen_same_group_restart_transfers_the_captured_player_once` and `both_archive_entries_handoff_once_and_a_superseded_group_never_reaches_upstream` under matched host conditions. Preserve the failure evidence until resolved.
3. Before adoption, complete §11 cross-layer review for the presentation API and app adapters, verify native PiP and physical casting, and require passing CI and approval on the final head. The pilot used synthetic Linux fixtures only.

### Original pilot scope · 14 December 2026

Start from the §7 baseline. Keep the production candidate behavior-preserving. Test A and B are disposable changes on each design. Keep them out of any adoption PR.

1. Characterize all four flag pairs and test a runtime receiver with both flags clear. Preserve the sports receiver check, live pending message, remote-only multiview offer, replay and Stop semantics. Keep reactive reads subscribed and action checks untracked where applicable.
2. Separate the shared decision from notification. Verify that repeated queries post nothing and each refusal posts exactly its intended notice. Exercise the existing lifecycle boundaries in §7.2.
3. For Test A distinguish connection attempts from pairing removal and commands. In `stores/cast.rs`, lines 1061, 1130–1134 and 1534 all set busy. AirPlay can connect without a populated `connecting` field. Dropping every busy check would invalidate the experiment. Record any missing fact or added state as a cost. Hold adoption if the distinction cannot be verified.
4. For Test B change only the manual PiP message. Check automatic PiP, external playback and the control-strip explanation independently. Compare both diffs and report device coverage before deciding under §11.

The team found stronger evidence of duplicated policy here than in recording request construction.

## Current situation

Several playback features independently inspect casting state.

```text
                    Casting state
                    /     |     \
                   /      |      \
                  ▼       ▼       ▼
                PiP    External  Multiview
                        player
                  │       │       │
                  ▼       ▼       ▼
              Interpret Interpret Interpret
              casting   casting   casting
              policy    policy    policy
```

Changes to casting behavior may propagate into several features.

### Inventory on master `20fa5e423`

The #957 inventory (PiP, external player, `CastStore::local_blocked`, multiview) is incomplete. These production sites decide local-playback eligibility from raw cast state:

| Site | Check | Response |
|---|---|---|
| `playback/pip.rs:65,137` | `!remote && !busy` (reactive), `remote \|\| busy` (manual) | Suppress automatic entry; own toast |
| `playback/external_player.rs:280,412` | `remote \|\| busy`, then `local_blocked` for the notice | Internal fallback or notice |
| `playback/multiview.rs:113` | `remote` only | `Reason::Casting` |
| `playback/multiview.rs:272–274` | `remote \|\| busy \|\| local_blocked` | Sports multiview refused. `local_blocked` here can never fire, because the `\|\|` short-circuits |
| `playback/player.rs:1233,1280` | `local_blocked` | Recording / VOD playback refused with notice |
| `root/live_tune.rs:582,588` | `busy` gets its own toast ("Wait for the current cast request to finish."); `local_blocked` for non-live | Tune rejected |
| `root/recordings.rs:220` | `local_blocked` | Checkpoint before playback refused |
| `root/sports_tune.rs:978–980` | `!busy && owner.cast_target().is_none() && !local_blocked` | Uses the **runtime's** `cast_target()` as a second fact source next to the store's flags |
| `shell/input/player_actions.rs:26` | `remote \|\| busy` | Stop routes to cast stop |

Two findings:

- **`CastStore::local_blocked` is a predicate that also posts a notice.** Callers that only want the answer either duplicate `remote || busy` or rely on short-circuiting to avoid the notice.
- **Sports reads a second source of truth.** Before the experiment, establish whether `cast_target()` and the store flags can disagree.

Rendering-only reads (play bar, chooser, cast pairing, AirPlay screen) are not eligibility decisions and stay as they are.

## Proposed experiment

First, verify that the product actually requires these actions to share the same exclusion rule.

For example:

- Is local PiP prohibited while casting?
- Is local PiP prohibited while connecting?
- Is external playback prohibited while connecting?
- Is multiview subject to the same restriction?
- Are existing sessions allowed to continue?

We must establish where the policies genuinely match.

Where they do, introduce a single side-effect-free decision owned near the authoritative casting facts.

```text
                   Casting state
                         │
                         ▼
                Shared eligibility
                     decision
                         │
             ┌───────────┼───────────┐
             ▼           ▼           ▼
            PiP       External    Other valid
                       player      consumers
```

An illustrative API could look like:

```rust
enum LocalPlaybackRestriction {
    Casting,
    Connecting,
}

fn local_playback_restriction(
    &self,
) -> Option<LocalPlaybackRestriction>;
```

The calling feature remains responsible for its own response. The query must be side-effect-free. Split today's `local_blocked` into the query plus a separate `notify_local_blocked`, so that asking never posts a notice.

| Consumer | Response |
|---|---|
| Automatic PiP | Suppress automatic entry |
| Manual PiP | Show the appropriate explanation |
| External live playback | Fall back to internal playback |
| Explicit archive handoff | Handle the refusal and notify the viewer |
| Multiview | Apply its own independently established eligibility requirements |

### Important architectural decision

We should initially keep this decision close to the casting state owner.

If the necessary facts are application-level reactive signals, moving the decision directly into runtime could require duplicating that state. That would introduce another synchronization problem.

This is a good example of reducing coupling without automatically pushing everything down a layer.

## How to prove the improvement

Execute two temporary policy changes on isolated branches.

### Test A — Shared policy change

Temporarily allow local playback while casting is connecting, while continuing to prohibit it during an active remote session.

Measure:

- How many policy implementations change.
- How many consumers need modifications.
- Whether application behavior remains consistent.
- Whether reactive updates work correctly.

### Test B — Consumer-specific change

Change the manual PiP refusal explanation without altering external playback behavior.

This should remain local to PiP.

If the shared policy needs consumer-specific flags or branching to support the change, the proposed abstraction may be inappropriate.

## Required regression coverage

- Idle to connecting.
- Connecting to active casting.
- Active casting to idle.
- Cancellation during connection.
- Cast takeover during external-player resolution.
- Manual and automatic PiP.
- External playback fallback.
- Archive playback refusal.
- Notification counts.
- Window disposal and retry.
- Persistent player-surface continuity.
- Reactive subscription behavior.

### Acceptance criteria

Adopt the change only if:

- The consumers demonstrably share a business requirement.
- The shared rule has one implementation.
- Individual consumer behavior remains independent.
- Required lifecycle rechecks remain intact.
- No additional synchronized state is introduced.
- All applicable regression and platform tests pass.

Otherwise, discard the experiment.

---

# 9. Phase 5 — Experiment B: Recording operations

This experiment became more interesting through the review process.

My initial recommendation was to make recordings the first migration pilot.

The reviewers discovered that the current implementation already has significant encapsulation.

## What we discovered

At the reviewed #960 revision, several screens reach one recording submission site.

```text
Guide ──────────┐
Sports ─────────┤
Details ────────┼──► RecordingsStore
Channel menu ───┤           │
Play bar ───────┘           ▼
                     Recording port
                            │
                            ▼
                         Runtime
                            │
                            ▼
                          SQLite
```

This is already a valuable architectural property.

Moving the recording-window calculation into `iptv-core` may improve testability or portability. It would not necessarily reduce the number of independent implementations because the calculation is already shared.

## What remains questionable

The application can supply both:

```rust
Request
CaptureSelection
```

The selection describes the viewer's original intent. The request describes the adjusted recording window.

These values must agree.

The proposed experiment asks whether the API permits meaningful inconsistencies that a safer interface could eliminate.

## Step 1 — Establish the baseline

Using synthetic fixtures, hold the selected program and timestamps constant.

Attempt to:

- Change only the adjusted recording end.
- Change only the adjusted recording start.
- Change the source identity.
- Change the listing.
- Replace the playlist.
- Delay approval beyond program expiry.
- Submit an identical request twice.

Observe the actual persisted recording jobs and refusal reasons.

## Step 2 — Preserve the different time semantics

The review established that recording time has several distinct meanings.

| Moment | Responsibility |
|---|---|
| T0 — Selection | Determine the original request and fallback window |
| T1 — Approval | Advance the start time without extending the original fallback |
| T2 — Acceptance | Revalidate the selected content and current authorization |

For example, a viewer selects a program with 59 seconds remaining.

The current recording policy creates a fallback recording window of one hour.

If PIN approval takes 90 seconds:

- An exact airing selection should be refused because the original airing ended.
- A channel-based selection may still proceed if the channel remains valid.
- The fallback hour must remain anchored to the original selection time.

These distinctions must survive any refactoring.

The review also found that the application and runtime use different clock sources. The experiment must explicitly verify both.

## Step 3 — Determine whether an architectural change is justified

This is the most important decision.

Proceed only if:

1. A meaningful inconsistent recording request can actually be persisted.
2. There are multiple independent real callers constructing that request, or a documented imminent additional caller.
3. A safer interface can remove the inconsistency without increasing coordination complexity.

Otherwise, stop after the baseline.

## Step 4 — Evaluate a typed operation

If justified, the candidate would encapsulate recording preparation and approval.

Conceptually:

```text
CaptureSelection
        │
        ▼
Prepare recording command
        │
        ▼
Pending recording
        │
        ├── Cancel → Release pending operation
        │
        ▼
Parental approval
        │
        ▼
Approved recording command
        │
        ▼
Runtime acceptance
        │
        ▼
Transactional verification
```

The runtime would seal the recording values behind the existing adapter boundary.

The application would receive a one-use pending handle and remain responsible for displaying the PIN dialog and interacting with the viewer.

The portable domain would own deterministic recording-window calculations.

## Step 5 — Compare the designs

Measure whether the candidate:

- Eliminates inconsistent request combinations.
- Simplifies the application caller.
- Preserves recording behavior.
- Supports existing programmatic scheduling.
- Preserves portable and unavailable-platform builds.
- Avoids extra operation registries, callbacks and cancellation obligations.
- Makes the next recording rule change easier.

### Outcome: stopped at the first gate (14 December 2026)

The gate in Step 3.2 was checked on master `20fa5e423` after #960 merged:

```sh
git grep -nE 'schedule_(capture|recording)(_with_selection|_checked)?\(' origin/master -- crates hosts
```

| Caller | Kind |
|---|---|
| `iptv-app/src/stores/recordings.rs:593` | The only viewer-side request builder; every screen goes through it |
| `iptv-app/src/shell/ports/recordings.rs:136` | Forwards to runtime `schedule_capture` |
| `iptv-app/src/stores/fakes/recordings.rs`, `examples/library_preview.rs` | Fake port and example |
| `iptv-runtime` (`recordings.rs:939,948,1032`, completion, tests) | Programmatic and test scheduling |

There is one assembler and no documented second one, so the gate fails. **Decision: retain the existing recording interface. Do not run Steps 4–5.** Reopen only if the audit finds a second independent viewer-side assembler. The T0/T1/T2 semantics in Step 2 still stand as regression requirements for any future change to recordings.

---

# 10. What we should explicitly avoid

The reviewers converged on several architectural cautions.

## 10.1 Avoid a universal workflow token

The application currently contains several mechanisms:

- Playlist incarnations.
- Session epochs.
- Playback request tickets.
- Authorization grants.
- Grid admission checks.
- Operation generations.

They may look similar, but their semantics differ.

| Mechanism | What invalidates it |
|---|---|
| Playlist incarnation | Replacement of the underlying playlist |
| Operation ticket | Supersession by a newer operation |
| UI session epoch | Closure or replacement of a session |
| Selected content | Removal or material change to the target |
| Authorization | Permission or protection changes |
| Playback lease | Resource retirement or ownership transfer |

A single universal token would conflate these responsibilities.

The open PRs add more cases that one token cannot express:

- the requested vs committed split in #961;
- the unversioned foreground flag, and "disable vetoes, enable never authorizes", in #965;
- "wait until the worker has released staging" in #968.

#955 shows the opposite failure. A counter that serves as both redraw trigger and staleness token retires valid work. Keep each identity single-purpose.

What *is* worth standardizing is narrower: **a per-boundary rule** that source-scoped host events must carry the source token (#967).

Do not share a session counter, for now. The counters in group editing, Settings and the #955 phone handoff look alike, but they expire on different events. A common counter alone cannot validate either target (§6.1, §6.2 row 5).

We can standardize how developers think about validity while retaining operation-specific semantics.

## 10.2 Avoid a generic workflow engine

There is currently insufficient evidence to justify introducing abstractions such as:

```text
WorkflowManager
OperationCoordinator
UniversalActionContext
GenericAuthorizationPipeline
```

These could become additional layers through which every feature must communicate.

Prefer small, explicit, domain-specific operations.

## 10.3 Avoid turning runtime into a god object

Moving everything into `iptv-runtime` would merely relocate complexity.

The runtime should coordinate operations. Deterministic business rules should remain candidates for core, while legitimate presentation responsibilities remain with presentation and application.

## 10.4 Avoid architectural targets based on code size

Reducing `iptv-app` by 20% would be a poor objective on its own.

Moving 20,000 lines of code into runtime without simplifying the contracts might make the system harder to maintain.

Measure the work required to safely change behavior.

---

# 11. Phase 6 — Independent review and incremental adoption

## Phase 6 findings

**Audit snapshot · 14 December 2026.** Five agents reviewed the 21 questions in §6.1 against `2c1552e3f`. Their workflow IDs cover 42 distinct families. Eight local findings were assigned separately. These are source inspections unless a test result is identified. The cross-layer playback review cleared the §8 head. Adoption remains on hold.

| Owner | §6.1 rows and local scope | Assessment |
|---|---|---|
| p15 | 1–4 · W47 | Consolidate cast refusal as in §8. Keep routing, receiver ownership and retirement separate. Recording and VOD teardown overlap inside `playback/player.rs`, so measure that duplication within the owner. |
| p16 | 5–8 · W37, W39 | Follow delayed native events through publication. Keep the single recording assembler and distinct Cancel, Stop and shutdown effects. |
| p18 | 9–12 · W09, W43 | A prompt can become stale even when the writer still has a grant. #969 already unified Settings freshness. Preserve all four checks at use. |
| p17 | 13–17 · W38 | Retry pins a source. Selection, browser publication and refresh use different lifetimes. Test backoff across source replacement before changing ownership. |
| p19 | 18–21 · W13, W48 | Keep replacement, Clear and final shutdown distinct. Verify accepted import cancellation at the submission boundary. |

### Prioritized verification work

The first two items concern existing work. The remaining probes need controlled evidence before an implementation decision. This ordering reflects risk and the cost of checking it. It does not substitute for the categorized scan in §12.2.

1. **Playback refusal and ownership.** Finish §8 verification. Measure the added value of injection against the revised branch. A reduction already delivered by the combined action cannot count a second time.
2. **Import shutdown.** Three submitters at `iptv-runtime/src/data/{progress.rs:142,refresh_scheduler.rs:679,stored.rs:168}` carry cancellation through separate paths on the freeze. Check #968 before starting any new work. Hold an active native import across shutdown and verify cancellation, drain and timeout reporting. Keep cooperative queue coverage separate.
3. **Native event identity.** #970 tags Android Tracks. Android Error, Size, Format and Position plus mpv Position still need investigation (`PlayerContract.kt:251,267,279,377`, `mpv/mod.rs:1340`, `root/player.rs:344–349`). Hold source A’s event until B is active. Check that B accepts its own event and rejects A’s. Capture identity at the originating boundary. An untagged emission alone does not prove stale publication.
4. **PIN recovery.** At `stores/parental.rs:1054–1072` a disposed window forwards a committed recovery notice to a fallback. A live window with a replaced request returns early. Hold a synthetic commit across replacement and verify exactly one recovery notice without restoring an expired grant. Reachability remains unproven.
5. **Refresh backoff.** At `iptv-runtime/src/library.rs:416–422` the attempt lookup uses the numeric source ID. After a failed attempt, replace the source with a new incarnation under the same ID. A due replacement should run while the original incarnation remains subject to backoff. This rule is testable without NSH.

**Retain as controls.** The four Settings checks at `store_service/parental_repo.rs:279,342,364,385` now call `settings_grant_current()`. They are four enforcement sites for one rule. On this same freeze, `stores/recordings.rs:593` is still the only viewer submission through `shell/ports/recordings.rs:136`. Phase 5 remains closed.

### Review and adoption criteria

Once the experiments are complete, size the review to the change. A single side-effect-free cast query needs only the implementing agent's comparison, plus one reviewer outside the implementation who checks the baseline and tries to falsify it. Use the full panel below only for a change that crosses layers or alters a public port.

| Reviewer | Responsibility |
|---|---|
| Implementing agent | Produce baseline, candidate and measured results |
| Independent native agent | Verify correctness and architectural claims |
| Native counterexample agent | Attempt to disprove the improvement |
| Claude CLI | Challenge design, API ergonomics and maintenance costs |
| agy CLI | Challenge lifecycle, portability and integration risks |
| Coordinator | Consolidate conflicting evidence and decide disposition |

Each experiment should receive one of three outcomes.

| Decision | Meaning |
|---|---|
| **Adopt** | Demonstrated improvement with preserved behavior |
| **Hold** | Insufficient evidence or unclear maintenance benefit |
| **Discard** | Additional complexity or semantic differences outweigh the benefit |

A successful experiment should lead to a small production PR.

It should not automatically trigger application-wide migration.

---

# 12. Phase 7 — Structural coupling audit

**Goal.** Know which structural couplings actually cost us, and remove the worst of them. Total counts mix healthy delegation with real coupling (§7.1), so the audit categorizes every crossing first and fixes by category, not by total.

### Approach: established practice

Two established models describe the §7.1 categories.

- **Connascence** (Page-Jones; popularized by Weirich) grades coupling by kind, from weak to strong: name, type, meaning, algorithm, execution order, timing. Weaken the strong forms, and keep any that remain inside one module. Raw fact reads are connascence of meaning and algorithm. Protocols are connascence of execution order. Delegated decisions are connascence of name.
- **Balanced coupling** (Khononov, *Balancing Coupling in Software Design*, 2024) adds distance and volatility next to strength. Strong coupling is acceptable at short distance, long distance needs weak coupling, and coupling to things that rarely change matters little. Phase 7 ranks findings the same way: category, then lateral or local, then churn.

The common conclusion: do not chase the count. Weaken the coupling, shorten the distance, or point it at something stable. Counts fall as a side effect of a few specific moves.

| Practice | Source | Categories it reduces | Patina example |
|---|---|---|---|
| Composition root and constructor injection instead of a lookup at every call site | Seemann, *Dependency Injection* (service locator as an anti-pattern) | 3, 5 | `root::<feature>::store(owner)` resolves the store from `WindowSet` on every call. Wire a narrow capability once in `shell/app.rs`, where stores are built |
| Deep modules; tell, don't ask | Ousterhout, *A Philosophy of Software Design*; Law of Demeter | 1, 2 | `refuse_local_playback(ui)` instead of a query, then a notify |
| Types that enforce order | Typestate, `#[must_use]` tokens, cleanup on `Drop` | 2 | The pending recording handle (§9); cancel registration folded into `submit_import` (#968) |
| Functional core, imperative shell | Bernhardt, *Boundaries* | 1 | `local_playback_restriction` as a pure function; only the shell posts notices |
| Data down, events up: owners publish derived values | Elm, Redux and reactive UI practice | 1, 6 | Inject a derived restriction signal instead of letting each consumer read `remote` and `busy` |
| Acyclic, levelized dependencies that point toward stable code | Martin (ADP, SDP); Lakos, *Large-Scale C++ Software Design* | 3 | Route lateral root-to-root calls through an injected hook or the shared owner |
| Remove the middle man, balanced against Hide Delegate | Fowler, *Refactoring* | 5 | Delete forwarders whose only job is lookup-and-call |
| Fitness functions with ratchets | Ford, Parsons and Kua, *Building Evolutionary Architectures* | All | Ratchet categories 1–3 and 5 after a fix, not totals |

**Known traps.**

- **Inject required capabilities at construction.** Never rely on an optional bind after construction. In §12.6, replacing a category 5 forwarder with a separate `Player::bind_controls` call introduced a category 2 protocol. Callers had to construct, bind, then use the player. Skipping the bind silently dropped mode commands. If the constructor cannot supply the capability, keep the existing lookup until a builder can return a fully initialized value.
- **A generic event bus or workflow engine "to decouple".** It replaces visible name coupling with hidden coupling on string names and timing, which the scanner cannot see (§10.2).
- **New crates or layers.** They move edges without weakening them (§10.3, §10.4).
- **Injecting one closure per raw fact.** The play bar hooks in `root/play_bar.rs` pass `cast_is_busy` and `cast_is_remote` as separate closures that each call `root::cast::*`. The edges move into the hook builder, and the consumer still interprets raw state. Inject decisions and commands instead.
- **A capability that assembles the rule's inputs.** The §12.5 pilot computed `local_playback_restriction(store.is_remote(), store.is_busy())` inside `wiring/cast_playback.rs`, while `root/cast.rs` did the same for Sports. When Test A added an input, both changed, and the replay needed 5 production files against 4 on #974. The capability had copied the input-gathering instead of removing it.

**Where the edges are.** On master `2c1552e3f`, `playback/` makes 265 calls into `root::player`, its own feature root and therefore short distance. Only 23 go to `root::cast`, but those cross features and carry the raw flags (`is_remote` 8, `is_busy` 5, `local_blocked` 4). The lateral targets with the most calls are `root::chrome` (91) and `root::guide` (68). Prioritize by category and distance, not by raw call count.

## 12.1 Make the scanner categorize

1. **Split feature operations.** In `root-functions.tsv`, relabel each feature-operation as *fact*, *decision* or *command*. Review the existing labels at the same time: the pilot relabelled `is_busy` as a forwarder and `local_playback_restriction` as builder-or-workflow.
2. **Inherit categories.** Give each row of `store-root-operation-edges.tsv` and each counted root call the category of the function it calls.
3. **Detect protocols.** Flag a caller function that calls two or more root functions of the same feature on one path, and a known pairing such as cancel registration before submission. Treat these as candidates for review, not verdicts.
4. **Split lateral calls.** Report root-to-root calls between features separately from calls within one feature.
5. **Report by category.** Have `tools/ci/coupling-report.py` show the net change per category for a PR, beside the existing totals.
6. **Validate on known data.** Use the 25 pilot edge changes in §8 as a labelled fixture: the classifier must reproduce the table there before its counts are trusted.

## 12.2 Inventory and rank

Run the categorized scan on frozen master (`a20580fae`, or current master if it has moved). For each feature, record counts in categories 1, 2, 3 and 5.

Rank each finding by:

| Factor | Higher priority when |
|---|---|
| Category | 1–3 before 5–6; 7–10 are not findings |
| Fan-out | Many callers interpret or sequence the same owner's state |
| Defect link | The coupling appears in a §6.1 finding or a confirmed audit defect |
| Churn | The files involved change often (git history) |
| Fix cost | A combined operation, injected hook or deletion fixes it locally |

**Critical** means category 1–3, at least three callers or a linked defect, and a local fix. Start with critical findings only.

### Known candidates · categories 1 and 3 on `ecc593e6c`

**Re-audit · 15 December, integrated master `7dc0c3f4f`.** [Later assessment and measurement limits](2026-12-15-phase-12-campaign-assessment.md). Four caller obligations disappeared, seven were reduced and 40 remained unchanged. None of the original groups worsened. These are overlapping findings, so the counts do not measure a percentage reduction in risk.

| Original category | Eliminated | Reduced | Unchanged | Worsened |
|---|---:|---:|---:|---:|
| 1 · Cross-owner decisions | 4 | 2 | 11 | 0 |
| 3 · Lateral root calls | 0 | 5 | 29 | 0 |

The clearest caller gains are Schedule eligibility and typed Settings guards. Independent review corrected row 32. Three manual-order comparisons became one runtime rule, but the four original callers already used named queries. Three of the five fixes proposed in the earlier Category 3 review are represented on master. Input ownership and score privacy still need integration. Direct cross-feature calls rose from 669 to 673. Two Sports targets crossed the three-caller threshold. Track stage release with row 42 and keep the separate cancellation, labeling and playback uses of `starting` under review. Verify the Cast initialization order separately as a Category 2 risk.

**Follow-up queue · 15 December.** All three owners acknowledged. The comparison above stays pinned to the audit revision. Recheck the following work on integrated master.

| Order | Rows and owner | Work and acceptance |
|---|---|---|
| 1 | 40 · p17 | Finish #1013 through its existing reviewer and CI process. Defer refresh matching while the Sports question owns input and resume on the same stream. |
| 2 | 4 and 9 · p1B | Reuse the score privacy candidate `5844573c8` after #1013 merges. Verify live, replay, kickoff, Search, history and secondary-window behavior on the integrated base. |
| 3 | 42 and 45 · p18 | Probe stale stage release, secondary surfaces, connecting predecessors, rollback, promotion and channel handoff in parallel. Reuse #994 and #1007. Review the remaining obligations before making changes. Integrate any justified changes after score privacy. |

**Original baseline.** Channel eligibility had the largest repeated decision with a bounded fix. The highest-ranked lateral dependency is a reactive signal. Removing those calls is useful only if consumers keep updating and wiring cost falls.

| Scope | Evidence | Critical groups |
|---|---|---:|
| 1 · Cross-owner decisions | 886 decision reads in 499 groups. Separate ledger entries cover 801 rendering reads, 921 exemptions and 86 pilot exclusions | 17 |
| 3 · Lateral root calls | 669 calls from 169 functions to 282 targets across 184 ordered feature pairs. 633 calls in 264 ranked groups and 36 excluded pilot calls | 34 |

The **51 critical groups** meet the local-change and fan-out test. They are candidates for characterization. A single source expression can be both a raw decision and a lateral call. Counts overlap. This static audit established no new production failure. Categories 2 and 5 remain outside this pass.

| Rank | Candidate | Callers | 90-day commits | First check |
|---:|---|---:|---:|---|
| 1 | `shared::data_version` | 12 | 115 | Supply the revision signal at hook construction. Verify subscribers still invalidate on content changes. |
| 2 | Schedule block eligibility | 11 | 140 | Ask Schedule for a typed result. Test allowed, channel-blocked and group-blocked paths, including silent Sports and visible player feedback. Keep menu editing and PIN authorization separate. |
| 3 | `chrome::keys_shown` | 7 | 57 | Provide the existing input decision to view builders. Preserve key versus pointer behavior. |
| 4 | `sports_watch::history_scores_hidden` | 6 | 92 | Bind the score privacy decision for labels. Check for leakage after a setting change. |
| 5 | `sports::choice_for` | 6 | 61 | Bind the existing event choice operation to its consumer. Recheck event identity at use. |
| 6 | Settings PIN scope | 6 | 59 | Decode the scope once on the settings owner. Separately characterize effective grant checks (13), credential-present routes (23) and stricter edits when no PIN exists. |

**Scanner reconciliation.** #975 counted 617 tokens. Removing 18 enum constructors leaves 599 direct calls. It missed **70 of 669 calls (10.5%)** across 17 imported names, 5 aliases, 2 relative calls, 15 re-exports, 4 associated functions and 27 receiver methods. Of those, 45 target `live_tune`. The relative calls are `root/multiview.rs:367` and `root/search.rs:121`. Counting free functions alone gives 638. Use resolved targets when comparing future branches.

**Where to hold.** `sports::store` has 24 callers and `player::try_player` has 23. Both serve multiple decisions. Replacing each with another lookup has no bounded benefit. Keep #969 as the W41 writer control and #962 as the captured VPN intent control. The host token gap from #967 belongs in the protocol pass.

**Reading the list.** Paths start at `crates/iptv-app/src/`. A caller is an enclosing function within a file, including its closures. Multiple reads can share a line. Category 1 groups an owner and a decision. Category 3 groups an owner and a target, combining tracked and untracked counterparts. Critical comes first, then direct defect evidence, caller count, workflow association, churn and local cost. Q numbers follow §6.1 table order. W numbers refer to workflow families. Related PRs give context. A dash means no substantiated link. The 90-day count deduplicates non-merge commits touching caller files and the target declaration or matching app owner modules. For external owners it covers app callers only.

The coordinator checkout contains `target/operation-audit/structural-ecc593e6c/report.md`. Its site ledger retains the individual functions, raw facts, display reads and exemptions. All 1,011 scanner candidates reconcile by file, line and multiplicity. The five source reviews also examined ports, hooks, fields, platform code and relative paths. Static resolution can miss dynamic dispatch, generated code and indirect callbacks. The labels and local cost estimates need confirmation before changes.

<details>
<summary>Critical candidates · 1–51</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 1 | 3 · shared | data_version · Track content invalidation | 12 / 10 / 14 | 115 | Q18 | yes | Pass the read-only data revision signal to existing hook builders. Preserve subscriptions | root/channels_list.rs:96,129 root/chooser.rs:34 root/guide.rs:56 root/live_tune/selection.rs:30 root/multiview.rs:21,30,497 root/organization.rs:188 root/play_bar.rs:159 root/search.rs:95 root/settings_screen.rs:112 root/sports.rs:705,1011 |
| 2 | 1 · schedule | Do channel or group blocks prohibit playback? | 11 / 7 / 12 | 140 | W14 W17 W41 | yes | Return typed eligibility from Schedule. Keep block reasons, silent paths, visibility and PIN checks distinct | playback/browse_playback.rs:325 playback/multiview/lifecycle.rs:28 playback/player.rs:1060,1094,1122,1965,2612 playback/player/resume.rs:196 playback/player_keys.rs:283 root/sports.rs:643,721 stores/play_bar.rs:214 |
| 3 | 3 · chrome | keys_shown · Determine key versus pointer affordances | 7 / 4 / 7 | 57 | W47 | yes | Provide the input modality signal to the view hooks at assembly | root/multiview.rs:56 root/panels.rs:35 root/play_bar.rs:47,265,478,496 root/playlists.rs:44 |
| 4 | 3 · sports_watch | history_scores_hidden · Protect scores in playback and history labels | 6 / 6 / 6 | 92 | W37 | yes | Inject the existing score-visibility decisions where labels are constructed. Keep history and playback scopes distinct | root/channels_list.rs:27 root/chooser.rs:55 root/favorites_editor.rs:20 root/guide.rs:69 root/multiview.rs:35 root/play_bar.rs:166 |
| 5 | 3 · sports | choice_for · Resolve an event playback choice | 6 / 1 / 6 | 61 | Q4 | yes | Bind a choice resolver in Sports watch and keep each identity check | root/sports_watch.rs:870,971,1165,1414,1514,1830 |
| 6 | 1 · settings | Does the configured PIN scope cover settings? | 6 / 4 / 6 | 59 | W41 W44 | yes | Ask Settings for typed scope. Preserve stricter parental edits, missing credentials and writer checks | shell/ports/epg_sources.rs:57 shell/ports/guide_repair.rs:41 stores/settings_screen.rs:549,670,1447 wiring/navigation.rs:12 |
| 7 | 3 · live_tune | LiveTuneEpoch::is_original · Check ownership of a pending tune | 6 / 1 / 6 | 54 | Q4 | yes | Bind a current-request predicate to the Sports request. Keep every check | root/sports_tune.rs:168,182,294,325,409,595 |
| 8 | 1 · chrome | Does recovery still target the displayed store failure? | 6 / 1 / 6 | 18 | W10 | yes | Keep exact failure identity in one recovery action and validate before publishing | shell/startup_view.rs:120,189,235,247,262,283 |
| 9 | 3 · sports_watch | protects_playback_labels · Protect scores in playback and history labels | 5 / 4 / 5 | 86 | W37 | yes | Inject the existing score-visibility decisions where labels are constructed. Keep history and playback scopes distinct | root/channels_list.rs:107,134 root/multiview.rs:33 root/panels.rs:159 root/play_bar.rs:163 |
| 10 | 3 · live_tune | live_target · Resolve a live parental target | 5 / 4 / 5 | 78 | Q9 | yes | Inject the owner target resolver, retaining subsequent authority checks | root/cast.rs:228 root/menu.rs:102 root/organization.rs:206 root/sports_tune.rs:758,1097 |
| 11 | 1 · guide | is viewer still on the selected guide list/group | 5 / 3 / 5 | 76 | W19, W25 | yes | Resolve the current list identity in Guide using the current schedule | playback/archive_playback.rs:127,172,277 playback/external_player.rs:215 root/live_tune.rs:420 |
| 12 | 1 · panels | Does channel-number entry own the current key? | 5 / 2 / 6 | 68 | Q2 | yes | Expose one number-key handler on the panels owner that reports whether it consumed the action | shell/back.rs:104,118,146 shell/input/number.rs:71,95,107 |
| 13 | 1 · parental | Is the scope active without a settings grant? | 5 / 4 / 5 | 63 | W44 | yes | Ask for the effective Settings guard using scope and live grant. Keep writer checks | shell/ports/epg_sources.rs:61 shell/ports/guide_repair.rs:45 stores/settings_screen.rs:672,1449 wiring/navigation.rs:14 |
| 14 | 3 · recordings | recording_active · Check recording state for controls | 5 / 2 / 5 | 55 | Q8 | yes | Pass a recording status decision to play bar and panel hooks | root/panels.rs:96,193,226 root/play_bar.rs:114,571 |
| 15 | 1 · runtime_recordings | May this update or exit retire the recording host? | 5 / 4 / 9 | 42 | W29,W50 | yes | Use the existing conditional recorder retirement operation where the platform permits, retaining after-confirmation authority | host/updates/linux.rs:131,150 host/updates/macos.rs:90,91 host/updates/package.rs:124,134 shell/desktop.rs:178,187,306 |
| 16 | 3 · live_tune | channel_identity · Map a live key to the current channel identity | 5 / 1 / 5 | 41 | Q6 | yes | Bind the existing resolver once to Sports watch. Resolve the key at each use | root/sports_watch.rs:460,509,738,770,781 |
| 17 | 1 · library | Is combined multi-playlist view active for menu actions? | 5 / 1 / 5 | 20 | W41 | yes | Ask the menu port for the available management target with its current source | stores/menu.rs:472,512,516,534,553 |
| 18 | 1 · settings | May Sports reminders run or open in this window? | 5 / 1 / 7 | 14 | W39 | yes | Reuse a wiring-local availability check with current settings and the relevant window lifetime | wiring/runtime_events/sports_reminders.rs:64,93,127,185,271,281,318 |
| 19 | 1 · multiview | Is channel list operating in multiview-picker mode? | 5 / 1 / 6 | 23 | - | yes | Store explicit ChannelsListMode (Browse vs MultiviewPick) on ChannelsListStore at open instead of polling multiview 6 times, Store explicit ChannelsListMode on ChannelsListStore at open | stores/channels_list.rs:272,303,313,331,340,405 |
| 20 | 1 · panels | Should held player controls stay visible? | 4 / 2 / 4 | 127 | W16 | yes | Let the panels or play-bar owner release only the matching hold | shell/app.rs:1547 shell/input.rs:1044,1064,1074 |
| 21 | 3 · shared | library_shown, library_shown_untracked · Identify the active library screen | 4 / 4 / 4 | 105 | Q17 | yes | Bind a named library visibility question, preserving action-time reads | root/guide.rs:59 root/live_tune.rs:764 root/menu.rs:108 root/sports.rs:667 |
| 22 | 3 · play_bar | shows · Determine whether playback controls own input | 4 / 4 / 4 | 84 | W47 | yes | Expose a named PlayBar input or visibility decision to hooks | root/cast.rs:176 root/panels.rs:326 root/rate_match.rs:138 root/sports_watch.rs:1382 |
| 23 | 1 · parental | Is a PIN configured and settings access still locked? | 4 / 4 / 8 | 61 | W03 W04 W44 W45 | yes | Expose the existing credential-and-lock decision on Parental. Keep session checks in the UI | shell/ports/playlists.rs:61 shell/ports/wizard.rs:32 stores/settings_screen.rs:1745 wiring/navigation.rs:33,34 |
| 24 | 3 · shared | favorites_contains · Read current favorite membership | 4 / 4 / 4 | 61 | Q19 | yes | Bind membership queries where views are built. Avoid exposing mutable state | root/guide.rs:77 root/menu.rs:109 root/panels.rs:80 root/play_bar.rs:127 |
| 25 | 3 · live_tune | LiveTuneEpoch::of · Acquire the window tune epoch | 4 / 1 / 4 | 54 | Q4 | yes | Capture the existing epoch handle when constructing Sports tune state | root/sports_tune.rs:162,292,319,589 |
| 26 | 3 · live_tune | current_channel · Identify the currently playing live selection | 4 / 1 / 4 | 41 | Q6 | yes | Inject a live-selection projection into Sports watch, keeping tracked reads | root/sports_watch.rs:332,624,662,719 |
| 27 | 1 · chrome | Does keyboard input change multiview controls? | 4 / 3 / 4 | 39 | W47 | yes | Pass the Chrome input decision into the relevant control hook | playback/multiview.rs:561,588 playback/multiview/lifecycle.rs:123 playback/multiview/pointer.rs:64 |
| 28 | 1 · runtime_playlist | Does this selection still identify the same playlist? | 4 / 2 / 4 | 6 | Q12 | yes | Validate the captured incarnation in the existing runtime or repo operation | shell/ports/guide_assign.rs:28,80 shell/ports/playlists.rs:45,114 |
| 29 | 3 · panels | shown, shown_untracked · Read current panel visibility | 4 / 2 / 4 | 58 | - | yes | Bind a panel visibility accessor and preserve tracking at the caller | root/rate_match.rs:128 root/sports_watch.rs:306,1257,1506 |
| 30 | 3 · menu | is_description_open, is_description_open_untracked · Control description ownership | 4 / 2 / 4 | 55 | - | yes | Inject description commands and a visibility projection into the relevant opener | root/panels.rs:322 root/play_bar.rs:486,512,633 |
| 31 | 3 · shared | now_ms · Read the current clock in view hooks | 4 / 4 / 4 | 45 | - | yes | Inject the existing clock source once per window. Preserve controlled time in tests | root/guide.rs:50 root/multiview.rs:38 root/panels.rs:128 root/pip.rs:22 |
| 32 | 1 · settings | Is manual playlist ordering enabled? | 4 / 2 / 4 | 25 | - | yes | Expose the manual ordering precondition through the organization port | stores/menu.rs:791 stores/organization.rs:333,707,808 |
| 33 | 3 · live_tune | play_recent · Tune a recent channel | 3 / 3 / 3 | 110 | Q4 | yes | Supply the recent-channel action at navigation assembly | root/chooser.rs:31 root/play_bar.rs:191 root/sports.rs:1403 |
| 34 | 3 · recordings | remember · Preserve the airing before a prompt | 3 / 3 / 3 | 89 | Q7 | yes | Combine capture of origin with opening the recording action. Keep checks at acceptance | root/live_tune.rs:434 root/menu.rs:118 root/play_bar.rs:459 |
| 35 | 3 · play_bar | strip_open · Determine whether playback controls own input | 3 / 2 / 3 | 81 | W47 | yes | Expose a named PlayBar input or visibility decision to hooks | root/sports.rs:886 root/sports_watch.rs:213,1255 |
| 36 | 3 · menu | open_sports · Control the Sports menu | 3 / 2 / 3 | 75 | W37 | yes | Inject the Sports menu route at assembly | root/sports.rs:735,1440 root/sports_watch.rs:1601 |
| 37 | 3 · guide | focus, focus_untracked · Read guide focus for cross-feature navigation | 3 / 3 / 3 | 74 | Q17 | yes | Inject a focus accessor with caller-controlled tracking | root/live_tune.rs:365 root/menu.rs:54 root/organization.rs:229 |
| 38 | 3 · player | facts · Resolve a playback snapshot provider | 3 / 2 / 6 | 66 | Q2 | yes | Pass the existing PlaybackFacts handle at hook creation | root/cast.rs:192,195,198,200 root/live_tune.rs:124,745 |
| 39 | 3 · chooser | close · Dismiss the owning chooser | 3 / 3 / 3 | 63 | Q3 | yes | Inject a scoped dismissal callback, preserving the picker-kind check | root/cast.rs:242 root/panels.rs:320 root/play_bar.rs:640 |
| 40 | 3 · sports_watch | asking · Test whether a Sports choice is pending | 3 / 1 / 3 | 60 | Q9 | yes | Bind the pending-choice decision to PlayBar construction | root/play_bar.rs:49,247,482 |
| 41 | 3 · shared | with_favorites · Read current favorite membership | 3 / 3 / 3 | 59 | Q19 | yes | Bind membership queries where views are built. Avoid exposing mutable state | root/favorites_editor.rs:18 root/menu.rs:238 root/sports.rs:612 |
| 42 | 3 · live_tune | LiveTuneEpoch::set_deferred_reauthorization · Manage deferred reauthorization on handoff | 3 / 1 / 4 | 54 | Q9 | yes | Combine defer and resume bookkeeping in the live-tune owner without dropping the resume check | root/sports_tune.rs:300,305,343,418 |
| 43 | 3 · chooser | is_any_open, is_any_open_untracked · Identify the chooser that owns input | 3 / 2 / 3 | 53 | W47 | yes | Bind a chooser projection and preserve action-time untracked reads | root/panels.rs:319 root/play_bar.rs:485,511 |
| 44 | 3 · chooser | open_kind, open_kind_untracked · Identify the chooser that owns input | 3 / 2 / 4 | 51 | W47 | yes | Bind a chooser projection and preserve action-time untracked reads | root/cast.rs:230 root/play_bar.rs:107,111,639 |
| 45 | 3 · sports_tune | cancel · Retire a pending Sports tune | 3 / 1 / 5 | 49 | Q4 | yes | Provide an owner command that preserves the cancellation reason | root/sports.rs:160,571,740,786,1402 |
| 46 | 1 · host | Are background workers available for recordings? | 3 / 1 / 3 | 41 | W28 | yes | Expose worker availability through the recording port. Preserve channel eligibility separately | stores/recordings.rs:202,336,416 |
| 47 | 3 · live_tune | played_live_key · Identify the currently playing live selection | 3 / 1 / 3 | 41 | Q6 | yes | Inject a live-selection projection into Sports watch, keeping tracked reads | root/sports_watch.rs:459,537,781 |
| 48 | 3 · playlists | open_only · Open the selected playlist | 3 / 2 / 3 | 38 | Q14 | yes | Inject the source-scoped editor route | root/menu.rs:148,343 root/settings_screen.rs:81 |
| 49 | 3 · menu | open_description · Control description ownership | 3 / 3 / 3 | 87 | - | yes | Inject description commands and a visibility projection into the relevant opener | root/live_tune.rs:436 root/play_bar.rs:466 root/search.rs:148 |
| 50 | 3 · guide | command · Send a guide command | 3 / 3 / 3 | 66 | - | yes | Bind the typed guide dispatcher at composition | root/chrome.rs:183 root/live_tune.rs:687 root/organization.rs:232 |
| 51 | 1 · player + vod | Is live channel strip offered for current playback? | 3 / 1 / 8 | 55 | - | yes | Let playback return the eligible live strip channel, excluding on-demand content | stores/play_bar.rs:179,180,181,203,206,227 |

</details>

<details>
<summary>Other decision groups · 52–214</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 52 | 1 · vpn | Capture intended VPN toggle target before PIN wait | 1 / 1 / 1 | 26 | #962, W44,Q9 | no | Preserve captured intent and the session guard added in #962. Keep the busy check separate | stores/settings_screen.rs:1582 |
| 59 | 1 · player | live-playback-active-guard | 13 / 6 / 18 | 127 | - | no | Check live playing channel for touch-zap eligibility, Check whether current playback is live vs replay in on_outcome, Use PlaybackFacts::is_live() in protects_playback_labels, Use PlaybackFacts::is_live() instead of raw playback!=Live check, Use PlaybackFacts::is_live() instead of raw playback==Live check, Use PlaybackFacts::is_live_tv() instead of playback==Live &amp;&amp; !on_demand::active, Use PlaybackFacts::is_live_tv_untracked() for show_playing banner routing, Use PlaybackFacts::main_live_channel() for Record control eligibility, Use PlaybackFacts::main_live_channel() for RecordingsHooks::playing_live_channel, Use PlaybackFacts::main_live_channel() for live_banner_channel, Use PlaybackFacts::main_live_key() instead of playing + !on_demand::active + main().key, Use PlaybackFacts::playing_live_channel() for strip-hint eligibility, Use PlaybackFacts::playing_live_channel() instead of playback==Live + playing | root/live_tune.rs:370,371 root/live_tune/selection.rs:37,52,88 root/panels.rs:38,39,224,228,286,292,417 root/recordings.rs:213,217 root/sports.rs:103,108 root/sports_watch.rs:335,718 |
| 62 | 1 · playback::player | session-identity-check | 9 / 4 / 13 | 86 | Q5 | no | Expose session identity via PlaybackFacts/LiveTune instead of calling playback::player from root/ | root/live_tune.rs:157,257,277 root/live_tune/selection.rs:117,125,138 root/recordings.rs:87,118 root/sports_watch.rs:350,418,623,638,641 |
| 63 | 1 · player | Which window or surface owns this action? | 8 / 6 / 8 | 133 | Q2 | no | Keep surface ownership explicit in the window dispatcher | shell/app.rs:864,1559 shell/back.rs:312 shell/input.rs:607 shell/input/number.rs:68 shell/input/player_actions.rs:7,41 wiring/data/pages.rs:44 |
| 64 | 1 · player | is a channel currently playing for PiP/multiview/window eligibility | 8 / 3 / 9 | 97 | W16, W23, W24 | no | cross-playback capability check. retain until player capability | playback/multiview.rs:96,125,290,338,576,583 playback/pip.rs:64,124 playback/player_windows.rs:140 |
| 66 | 1 · player | catchup-replay-active-guard | 8 / 3 / 8 | 80 | - | no | Expose PlaybackFacts::can_seek_timeline() instead of CatchUp &#124;&#124; seekable, Expose PlaybackFacts::has_timeline() instead of CatchUp &#124;&#124; on_demand::active, Extend confirmation end time when confirming a catch-up replay, Read active catch-up window via PlaybackFacts, Read active catch-up window via PlaybackFacts instead of destructuring Playback::CatchUp, Select listing minute from catch-up vs live playback, Use PlaybackFacts::is_catchup() instead of matching Playback::CatchUp, Use PlaybackFacts::is_catchup() instead of raw playback==Live negation | root/live_tune/selection.rs:75 root/play_bar.rs:258,311 root/sports_watch.rs:67,612,619,1272,1555 |
| 67 | 1 · player | is current window main surface 0 or auxiliary surface | 7 / 4 / 7 | 99 | Q2, W14, W16, W23, W24 | no | window surface identity (Row 2). keep narrow | playback/external_player.rs:273 playback/multiview.rs:124,270 playback/pip.rs:164 playback/player_windows.rs:34,115,165 |
| 69 | 1 · guide | Which focused guide target owns the next action? | 7 / 5 / 11 | 85 | W14 | no | Keep focus and original selection when dispatching. use an existing focused action where applicable | shell/input.rs:1156 shell/input/guide_actions.rs:10,11,25,28,39,104 shell/input/number.rs:29,53 wiring/data/pages.rs:55 wiring/settings_wiring.rs:51 |
| 71 | 1 · player | is current playback live or catch-up/on-demand | 7 / 5 / 7 | 72 | Q2, W14, W19, W24 | no | playback mode check across playback submodules | playback/archive_playback.rs:245 playback/browse_playback.rs:337,409 playback/external_player.rs:136 playback/multiview.rs:271,344 playback/multiview/lifecycle.rs:71 |
| 72 | 1 · player | which channel is currently playing locally | 7 / 4 / 8 | 61 | W14, W19, W25 | no | playback state read across playback submodules | playback/archive_playback.rs:132,244 playback/browse_playback.rs:336,407 playback/external_player.rs:133,179,200 playback/multiview/lifecycle.rs:70 |
| 75 | 1 · update_prompt | Does the current update prompt still own the installation? | 5 / 5 / 10 | 40 | W13 | no | Retain prompt and installer identity at the platform handoff, including after waits | host/updates.rs:174 host/updates/android_install.rs:339,367 host/updates/linux.rs:18,127 host/updates/macos.rs:77 host/updates/package.rs:78,103 |
| 76 | 1 · sparkle_delegate | Does this signed update session still permit the native transition? | 5 / 1 / 8 | 6 | W13 | no | Keep version and current session at the Sparkle handoff. do not infer from dialog alone | host/updates/macos_sparkle.m:163,212,238,430,454,459 |
| 77 | 1 · player | main-window-surface-check | 5 / 4 / 7 | 94 | - | no | Expose PlaybackFacts::is_main_surface() for panel control offer, Pass main-surface flag or PlaybackFacts::is_main_surface() into airplay_picker, Use PlaybackFacts::is_main_surface() for Recordings control eligibility, Use PlaybackFacts::is_main_surface() for Search control eligibility, Use PlaybackFacts::is_main_surface() for Sports hub offer, Use PlaybackFacts::main_live_channel() for Record control eligibility, Use PlaybackFacts::main_live_channel() for RecordingsHooks::playing_live_channel | root/cast.rs:172 root/panels.rs:185,223,232,235 root/recordings.rs:212 root/sports.rs:66 |
| 78 | 1 · live_tune | live-tune-session-state | 5 / 1 / 5 | 81 | - | no | Check whether pending live sports tune is still starting, Read active channel identity from LiveTuneFacts snapshot, Read current channel identity from LiveTuneFacts, Read current channel identity in protects_playback_labels, Read ready replay key from LiveTuneFacts | root/sports_watch.rs:332,526,624,719,753 |
| 79 | 1 · sports_watch | Does Sports verification own the current input? | 4 / 3 / 4 | 146 | W15 | no | Ask the Sports owner whether this input is consumed. retain overlay precedence | shell/app.rs:1480,1523 shell/back.rs:291 shell/input.rs:119 |
| 80 | 1 · chrome | Which active surface owns this key? | 4 / 3 / 4 | 115 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/app.rs:1396,1581 shell/input.rs:1113 shell/overlays.rs:24 |
| 81 | 1 · menu | Which active surface owns this key? | 4 / 2 / 7 | 96 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/input.rs:777,950,1036 shell/overlays.rs:93,94,96,97 |
| 82 | 1 · player | is local player currently paused | 4 / 2 / 4 | 89 | W16, W17, W23 | no | playback transport state read | playback/multiview.rs:322,426,579 playback/player_windows.rs:591 |
| 84 | 1 · guide | Which active surface owns this key? | 4 / 2 / 5 | 72 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/input.rs:167,400,526,533 shell/input/player_actions.rs:55 |
| 86 | 1 · sparkle_driver | Does this signed update session still permit the native transition? | 4 / 1 / 9 | 6 | W13 | no | Keep version and current session at the Sparkle handoff. do not infer from dialog alone | host/updates/macos_sparkle.m:308,312,318,432,439,456,464 |
| 87 | 1 · playback::on_demand | live-playback-active-guard | 4 / 3 / 4 | 62 | - | no | Use PlaybackFacts::is_live_tv() instead of playback==Live &amp;&amp; !on_demand::active, Use PlaybackFacts::is_live_tv_untracked() for show_playing banner routing, Use PlaybackFacts::is_on_demand() instead of calling playback::on_demand::active from root/, Use PlaybackFacts::main_live_channel() for live_banner_channel | root/live_tune/selection.rs:38 root/panels.rs:293,418 root/sports.rs:104 |
| 88 | 1 · channels_list | Which active surface owns this key? | 3 / 3 / 3 | 122 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/app.rs:1529 shell/input.rs:144 shell/overlays.rs:102 |
| 91 | 1 · player | Does this event still belong to the current playback or catalog? | 3 / 2 / 5 | 51 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | wiring/data/pages.rs:20,21 wiring/runtime_events.rs:26,44,201 |
| 93 | 1 · guide | which guide channel is targeted by browse autoplay | 3 / 1 / 8 | 38 | W14 | no | consolidate browse target selection in GuideStore | playback/browse_playback.rs:35,39,42,50,294,382,383,386 |
| 94 | 1 · device | how many decoder slots does device offer for multiview | 3 / 2 / 3 | 34 | W14, W24 | no | stable host capability query. inject DeviceFacts if converting playback | playback/multiview.rs:66,120 playback/multiview/lifecycle.rs:101 |
| 95 | 1 · player | Which surface may take the audio selection? | 3 / 1 / 3 | 30 | Q2 | no | Keep this cross-window routing in its owning audio dispatcher | wiring/listen.rs:29,35,45 |
| 96 | 1 · shared | does browse target still belong to shown playlist | 3 / 1 / 4 | 29 | Q14, Q18, W01, W14 | no | named SharedStore::is_shown_source(id) decision | playback/browse_playback.rs:25,71,395,454 |
| 97 | 1 · device | does device form factor support browse autoplay | 3 / 1 / 3 | 25 | W14, W24 | no | stable host capability query. inject DeviceFacts if converting playback | playback/browse_playback.rs:96,106,138 |
| 99 | 1 · AVPlayer | Has the receiver actually taken the video route? | 3 / 1 / 3 | 10 | W19,W20,W21 | no | Preserve separate video-route and audio-route evidence in the platform transport | host/native/apple_airplay.m:334,341,351 |
| 100 | 1 · airplay_bridge | Does this event still belong to the current playback or catalog? | 3 / 1 / 4 | 2 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | host/native/apple_airplay/transport.rs:308,317,339,399 |
| 101 | 1 · guide | game-guide-mode-guard | 3 / 3 / 4 | 106 | - | no | Expose GuideFacts::game_guide_league() instead of reading raw game_guide field, Expose GuideFacts::is_game_guide_active() instead of reading raw game_guide.is_some() | root/live_tune.rs:385 root/menu.rs:86,93 root/sports.rs:879 |
| 102 | 1 · sports_watch | play-bar-visibility-and-autohide | 3 / 1 / 3 | 60 | - | no | Include sports_watch::asking in shared overlay/accessibility-hidden predicate, Keep play bar hidden while sports verification question is active, Suppress showing play bar while sports verification question is active | root/play_bar.rs:49,247,482 |
| 103 | 1 · player_windows | audio-routing-owner | 3 / 3 / 5 | 32 | - | no | Unify main/secondary audible-window check with MediaStore/PlayerWindows, Unify main/secondary audible-window ownership in MediaStore/PlayerWindows, Unify per-surface volume/mute/delay resolution behind MediaStore::surface_audio(surface) | root/media.rs:25 root/multiview.rs:25 root/player.rs:49,54,60 |
| 104 | 1 · player | May startup resume still adopt this playback? | 2 / 2 / 2 | 110 | W14 | yes | Reuse the player admission and exact pending selection check across startup entry points | shell/app.rs:802 wiring/runtime_events.rs:35 |
| 105 | 1 · settings_screen | Which active surface owns this key? | 2 / 2 / 2 | 102 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/input.rs:148 shell/overlays.rs:87 |
| 106 | 1 · organization | Which active surface owns this key? | 2 / 2 / 2 | 93 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/app.rs:1078 shell/overlays.rs:68 |
| 107 | 1 · remote_editor | Which active surface owns this key? | 2 / 2 / 2 | 89 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/app.rs:678 shell/overlays.rs:76 |
| 111 | 1 · wizard | does open onboarding wizard suppress auto-resume playback | 2 / 2 / 3 | 79 | W03, W14 | yes | named WizardStore::suppresses_auto_resume() decision | playback/player.rs:2601 playback/player/resume.rs:63,103 |
| 112 | 1 · shared | which shown playlist owns last-watched history | 2 / 1 / 2 | 77 | Q18, W01, W42 | no | keep narrow shown-source query or pass via runtime | playback/player.rs:668,2605 |
| 114 | 1 · panels | Which active surface owns this key? | 2 / 1 / 2 | 72 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/input.rs:160,404 |
| 130 | 1 · player | Which destinations may this window offer? | 2 / 1 / 2 | 59 | Q2 | yes | Supply a named destination capability for the current player surface | guide/lists.rs:86,110 |
| 131 | 1 · sports_watch | pick verified alternative channel on sports playback failure | 2 / 1 / 2 | 57 | W15 | no | named SportsWatch decision (already narrow) | playback/player/recover.rs:278,317 |
| 132 | 1 · channels_list | should open channels list close on fullscreen or PiP entry | 2 / 2 / 2 | 55 | W14, W16 | yes | idempotent ChannelsListStore::close_if_open() command | playback/browse_playback.rs:341 playback/pip.rs:262 |
| 137 | 1 · channels_list | Which channel-list identity survives a catalog change? | 2 / 1 / 4 | 51 | Q17 | no | Capture stable bookmark identity at the owning list boundary, Give channel-list owner a bookmark/revalidation operation with an injected Guide catalog lookup, Pass Guide rail validity into channel-list revalidation | guide/lists.rs:653,654,826 |
| 145 | 1 · library | Verify playlist identity before toggling playlist visibility | 2 / 2 / 2 | 42 | Q12 | no | Identity validation across menu action, Identity validation across wait | stores/menu.rs:1820 stores/settings_screen.rs:726 |
| 146 | 1 · shared | Does this event still belong to the current playback or catalog? | 2 / 2 / 2 | 42 | W39, Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | wiring/runtime_events.rs:195 wiring/runtime_events/sports_reminders.rs:63 |
| 150 | 1 · guide | should browse-playback debounce timer arm or fire | 2 / 1 / 5 | 38 | W14 | yes | named GuideStore::browse_timer_state(now_ms) decision | playback/browse_playback.rs:275,351,354,360,369 |
| 153 | 1 · parental | Is the credential or the grant missing? | 2 / 2 / 4 | 35 | W41 W44 | yes | Expose strict missing-grant policy on Parental. Preserve the missing-PIN case | shell/ports/custom_groups.rs:27 stores/settings_screen.rs:551 |
| 155 | 1 · player_windows | is surface owned or paused by an auxiliary player window | 2 / 1 / 2 | 34 | Q2, W23, W24 | yes | named PlayerWindowsStore::surface_audio_or_pause(surface) query | playback/multiview.rs:200,435 |
| 158 | 1 · android_network | Does the discovered route belong to the current network? | 2 / 2 / 2 | 30 | W20,W21 | yes | Reuse the host topology validator with the captured generation before admitting the route | host/native/casting.rs:404 host/native/casting/android.rs:74 |
| 159 | 1 · settings | read raw Settings to compute browse autoplay policy/delay | 2 / 1 / 2 | 25 | W14 | yes | inject SettingsFacts or move policy to SettingsStore/presentation | playback/browse_playback.rs:131,135 |
| 162 | 1 · external_player | is archive PIN request still current against external handoff ticket | 2 / 1 / 4 | 22 | Q3, W19, W25 | no | necessary async validity recheck. encapsulate in external_player ticket handle | playback/archive_playback.rs:215,220,283,287 |
| 164 | 1 · host_window | May Sports reminders run or open in this window? | 2 / 1 / 2 | 14 | W39 | yes | Reuse a wiring-local availability check with current settings and the relevant window lifetime | wiring/runtime_events/sports_reminders.rs:62,128 |
| 165 | 1 · external_handoff | Does this event still belong to the current playback or catalog? | 2 / 1 / 2 | 14 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | host/native/external_player.rs:288,569 |
| 166 | 1 · player_windows | Which surface may take the audio selection? | 2 / 1 / 3 | 12 | Q2 | no | Keep this cross-window routing in its owning audio dispatcher | wiring/listen.rs:23,60 |
| 167 | 1 · vpn_controller | May the active VPN refresh its connection? | 2 / 1 / 2 | 7 | W44 | yes | Keep enabled eligibility inside the controller operation | host/native/credential_key/vpn/control.rs:110,125 |
| 168 | 1 · host_documents | Can the host offer or deliver a diagnostic export? | 2 / 2 / 4 | 6 | W10 | yes | Reuse diagnostics capability without erasing the native delivery fallback or user Cancel | host/diagnostics.rs:348,349 host/native/diagnostics.rs:1032,1060 |
| 169 | 1 · sports | When must the timeline reanchor after a pan? | 2 / 2 / 3 | 77 | - | no | Keep viewport geometry local and use the existing generation, Read generation and target together and apply them in the view | screens/sports_view/agenda.rs:80 screens/sports_view/timeline.rs:286 |
| 170 | 1 · player | Which previous channel loses parental access? | 2 / 2 / 2 | 69 | - | yes | Capture previous main playing channel target for parental handoff, Identify displaced channel on surface 0 during admission | root/live_tune.rs:931 root/sports_tune.rs:1096 |
| 171 | 1 · menu | popup-dismiss-before-action | 2 / 2 / 2 | 64 | - | no | Close open description panel before activating play-bar control, Dismiss open chooser/description before touch-zap | root/panels.rs:322 root/play_bar.rs:633 |
| 172 | 1 · channels_list | sports-banner-suppression | 2 / 2 / 2 | 63 | - | no | Avoid overwriting channel-list UI with switch banner, Suppress info banner while channel list is open over a live sports game | root/panels.rs:269 root/sports_watch.rs:304 |
| 174 | 1 · chooser | popup-dismiss-before-action | 2 / 2 / 2 | 61 | - | no | Close/toggle open chooser before activating play-bar control, Dismiss open chooser/description before touch-zap | root/panels.rs:319 root/play_bar.rs:639 |
| 175 | 1 · player | tracks-control-enabled | 2 / 2 / 2 | 61 | - | no | Expose PlaybackFacts::has_active_source() instead of reading raw main().source signal, Expose PlaybackFacts::has_track_choice(kind) instead of reading raw main().tracks signal | root/panels.rs:218 root/play_bar.rs:323 |
| 176 | 1 · play_bar | sports-verification-prompt-eligibility | 2 / 1 / 2 | 60 | - | no | Suppress verification prompt while play-bar strip is open, Tick live-games access state while play-bar strip is open | root/sports_watch.rs:213,1255 |
| 177 | 1 · sports_watch | recent-list-score-privacy | 2 / 2 / 2 | 60 | - | no | Add SportsWatch::protects_list_entry(entry) instead of pairing RECENT + history_scores_hidden | root/channels_list.rs:27 root/guide.rs:69 |
| 178 | 1 · chooser | cast-chooser-open-check | 2 / 2 / 2 | 59 | - | no | Expose ChooserStore::is_cast_open() instead of raw open_kind == Cast comparison, Expose ChooserStore::is_cast_open_untracked() instead of raw open_kind == Cast comparison | root/cast.rs:230 root/play_bar.rs:111 |
| 179 | 1 · panels | sports-verification-prompt-eligibility | 2 / 1 / 3 | 56 | - | no | Route verification shortcut based on whether panels are hidden, Suppress verification prompt while channel-number input is active, Suppress verification prompt while info/strip panel is shown | root/sports_watch.rs:1257,1262,1506 |
| 180 | 1 · device | Which host interaction should apply? | 2 / 2 / 2 | 53 | - | yes | Ask the device/input owner for the specific interaction capability | guide/grid.rs:491 screens/sports_view/timeline.rs:1553 |
| 181 | 1 · menu | play-bar-visibility-and-autohide | 2 / 1 / 2 | 53 | - | no | Hide play bar on compact screens when chooser/description is open, Keep play bar pinned open while chooser/menu/cast picker is open | root/play_bar.rs:486,512 |
| 182 | 1 · host | Offer Open in New Window action on desktop hosts? | 2 / 1 / 2 | 51 | - | yes | Fold player_popups_supported into can_open_player_window hook, Fold player_popups_supported into can_open_player_window hook instead of checking both | stores/menu.rs:690,706 |
| 183 | 1 · chooser | play-bar-visibility-and-autohide | 2 / 1 / 2 | 48 | - | no | Hide play bar on compact screens when chooser/description is open, Keep play bar pinned open while chooser/menu/cast picker is open | root/play_bar.rs:485,511 |
| 185 | 1 · shared | Which VOD destinations should the Guide offer? | 2 / 1 / 4 | 44 | - | yes | Expose one library capability covering visible VOD, any VOD, and enabled-playlist type | guide/lists.rs:95,96,118,119 |
| 186 | 1 · settings | info-on-switch-banner | 2 / 2 / 2 | 41 | - | no | Move INFO_ON_SWITCH banner decision into root::panels::show_switch_banner_if_enabled(ui) | root/live_tune/selection.rs:162 root/sports_watch.rs:312 |
| 187 | 1 · recordings | recording-control-eligibility | 2 / 1 / 3 | 39 | - | no | Expose RecordingsStore::can_toggle_record(channel) instead of combining busy + active + available, Expose RecordingsStore::record_control_offered() instead of combining record_now + recording_active | root/panels.rs:193,225,226 |
| 189 | 1 · chrome | play-bar-visibility-and-autohide | 2 / 1 / 2 | 36 | - | no | Auto-hide play bar on non-TV keyboard mode, Keep play bar hidden on non-TV keyboard mode | root/play_bar.rs:478,496 |
| 190 | 1 · playback::on_demand | catchup-replay-active-guard | 2 / 1 / 2 | 30 | - | no | Expose PlaybackFacts::can_seek_timeline() instead of CatchUp &#124;&#124; seekable, Expose PlaybackFacts::has_timeline() instead of CatchUp &#124;&#124; on_demand::active | root/play_bar.rs:260,312 |
| 191 | 1 · player | vod-return-destination | 2 / 1 / 2 | 28 | - | no | Expose PlaybackFacts::vod_return_target() instead of reading raw player.vod signal | root/vod.rs:38,59 |
| 192 | 1 · pip | cast-availability-surface-guard | 2 / 1 / 2 | 19 | - | no | Share unobstructed-video check for cast/AirPlay availability | root/cast.rs:172,188 |
| 193 | 1 · parental | parental-pin-gate-busy | 2 / 1 / 2 | 18 | - | yes | Treat open parental modal as busy PIN gate, Wake deferred tile prompts once parental PIN modal closes | root/sports_tune.rs:137,190 |
| 194 | 1 · wizard | Block opening Playlists screen while add-playlist Wizard is open | 2 / 1 / 2 | 11 | - | yes | Enforce overlay mutual exclusion in navigation coordinator, Enforce overlay mutual exclusion in navigation coordinator instead of PlaylistsStore polling wizard_is_open | stores/playlists.rs:200,221 |
| 195 | 1 · sports | Which Sports candidates are still playable in the game Guide? | 1 / 1 / 1 | 100 | W33 | no | Preserve the candidate time and stable content match in a named game-Guide lookup | guide/lists.rs:233 |
| 196 | 1 · player | Which on-demand selection owns the current action? | 1 / 1 / 5 | 99 | W26,W27 | yes | Ask the playback owner for the exact active selection or Retry eligibility | shell/app.rs:311,314,322,327 |
| 197 | 1 · sports | Which active surface owns this key? | 1 / 1 / 2 | 96 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:39,99 |
| 198 | 1 · device_sync | May first-library import advance the startup screen? | 1 / 1 / 1 | 91 | W01,W10,W11 | no | Keep wizard and device-import intent distinct. compose status where the first-library workflow owns it | shell/app.rs:694 |
| 199 | 1 · device_sync | Which first-library route is still eligible? | 1 / 1 / 1 | 91 | W01,W10,W11 | no | Preserve first-library presentation and sync lifetime in the composition owner | shell/app.rs:724 |
| 200 | 1 · wizard | Which first-library route is still eligible? | 1 / 1 / 3 | 87 | W01,W10,W11 | no | Preserve first-library presentation and wizard lifetime in the composition owner | shell/app.rs:412,696,719 |
| 201 | 1 · runtime_schedule | May first-library import advance the startup screen? | 1 / 1 / 1 | 86 | W01,W10,W11 | no | Keep wizard and device-import intent distinct. compose status where the first-library workflow owns it | shell/app.rs:712 |
| 202 | 1 · shared | May first-library import advance the startup screen? | 1 / 1 / 3 | 86 | W01,W10,W11 | no | Keep wizard and device-import intent distinct. compose status where the first-library workflow owns it | shell/app.rs:711,714 |
| 203 | 1 · player | Return directly to fullscreen when focused game is already playing | 1 / 1 / 1 | 78 | W37 | no | Playback state check for Sports activation routing | stores/sports.rs:1826 |
| 204 | 1 · play_bar | Should held player controls stay visible? | 1 / 1 / 1 | 74 | W16 | yes | Let the panels or play-bar owner release only the matching hold | shell/input.rs:1067 |
| 205 | 1 · sports | Query sports matches for search term | 1 / 1 / 1 | 73 | W35 | no | Cross-domain search provider hook | stores/search.rs:433 |
| 206 | 1 · menu | Does Back leave from the current rail root? | 1 / 1 / 2 | 69 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:74,75 |
| 207 | 1 · menu | Which surface or visible layer owns Back? | 1 / 1 / 2 | 69 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:159,160 |
| 208 | 1 · guide | Check whether sports airing channel is available in current schedule | 1 / 1 / 1 | 68 | W37 | no | Catalog availability lookup | stores/sports.rs:2101 |
| 209 | 1 · guide | Include user-confirmed guide channels in event watch choices | 1 / 1 / 1 | 68 | W37,W38 | no | Guide confirmation lookup | stores/sports.rs:2176 |
| 210 | 1 · guide | Mark watch choice as confirmed from guide mappings | 1 / 1 / 1 | 68 | W37,W38 | no | Guide confirmation lookup | stores/sports.rs:2202 |
| 211 | 1 · guide | Prefer user-confirmed channel match when ranking feeds | 1 / 1 / 1 | 68 | W37,W38 | no | Guide confirmation state read | stores/sports.rs:2142 |
| 212 | 1 · guide | pick fallback channel when opening auxiliary player window | 1 / 1 / 1 | 68 | W23 | no | named GuideStore::focused_channel() decision | playback/player_windows.rs:141 |
| 213 | 1 · sports | Offer Explore Sports button on first-run wizard | 1 / 1 / 1 | 68 | W03,W37 | no | Feature availability query at first-run open | stores/wizard.rs:225 |
| 214 | 1 · sports | Refresh Explore Sports visibility on first-run wizard | 1 / 1 / 1 | 68 | W03,W37 | no | Feature availability query | stores/wizard.rs:286 |

</details>

<details>
<summary>Other decision groups · 215–394</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 215 | 1 · multiview | does open multiview session block opening a player window | 1 / 1 / 1 | 66 | Q2, W23, W24 | yes | named MultiviewStore::blocks_player_window() decision | playback/player_windows.rs:29 |
| 216 | 1 · chooser | Does Back leave from the current rail root? | 1 / 1 / 1 | 66 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:76 |
| 217 | 1 · chooser | Which surface or visible layer owns Back? | 1 / 1 / 1 | 66 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:161 |
| 218 | 1 · panels | Does Back leave from the current rail root? | 1 / 1 / 1 | 64 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:72 |
| 219 | 1 · panels | Which surface or visible layer owns Back? | 1 / 1 / 2 | 64 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:157,301 |
| 220 | 1 · guide | Treat user-confirmed channel as trusted in sports panel | 1 / 1 / 1 | 63 | W37 | no | Guide confirmation lookup | stores/sports/options/panel.rs:424 |
| 221 | 1 · player | Does Back leave from the current rail root? | 1 / 1 / 1 | 63 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:97 |
| 222 | 1 · player | Which surface or visible layer owns Back? | 1 / 1 / 1 | 63 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:316 |
| 235 | 1 · shared | Boost favorite channels when ordering sports watch choices | 1 / 1 / 1 | 59 | W37,W38 | no | Favorites membership lookup | stores/sports.rs:2216 |
| 241 | 1 · guide | Does Back leave from the current rail root? | 1 / 1 / 2 | 58 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:81,86 |
| 242 | 1 · guide | Which surface or visible layer owns Back? | 1 / 1 / 1 | 58 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:166 |
| 243 | 1 · multiview | Does Back leave from the current rail root? | 1 / 1 / 1 | 58 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:83 |
| 250 | 1 · chooser | Which active surface owns this key? | 1 / 1 / 2 | 56 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:22,92 |
| 251 | 1 · host | Show AirPlay firewall setup after enabling AirPlay casting on Linux | 1 / 1 / 1 | 55 | W19 | yes | Delegate post-enable AirPlay setup check to CastStore/host hook instead of checking is_linux in SettingsStore | stores/settings_screen.rs:593 |
| 252 | 1 · channels_list | Does Back leave from the current rail root? | 1 / 1 / 1 | 55 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:82 |
| 259 | 1 · reminders | Check whether a reminder already exists for this sports event | 1 / 1 / 1 | 54 | W39 | no | Reminders state read for Add vs Cancel action | stores/sports.rs:2247 |
| 260 | 1 · reminders | Offer Set Reminder action only when reminder delivery is available | 1 / 1 / 1 | 54 | W39 | no | Reminders capability check | stores/sports.rs:2272 |
| 269 | 1 · cast | Which active surface owns this key? | 1 / 1 / 1 | 53 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:29 |
| 270 | 1 · panels | do visible player panels capture directional/ok keys | 1 / 1 / 1 | 53 | W17, W47 | no | named PanelsStore::handles_player_key(fullscreen) | playback/player_keys.rs:92 |
| 271 | 1 · panels | is control-strip button enabled for press_control | 1 / 1 / 1 | 53 | W17 | no | named PanelsStore decision (already narrow) | playback/player_keys.rs:318 |
| 282 | 1 · cast | Is network casting offered? | 1 / 1 / 1 | 52 | Q3 | yes | Ask Cast for the effective offer including network capability | root/play_bar.rs:330 |
| 283 | 1 · cast | Which transport command should the offer validate? | 1 / 1 / 1 | 52 | Q3 | yes | Ask Cast for the play or pause command supported now | root/play_bar.rs:342 |
| 284 | 1 · player | Which saved picture setting applies to this surface? | 1 / 1 / 2 | 51 | Q2 | no | Keep source-incarnation identity tied to the window's player, Retain global on-demand and source-scoped live settings selection | wiring/navigation.rs:65,71 |
| 285 | 1 · vod | Which active surface owns this key? | 1 / 1 / 1 | 51 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:48 |
| 286 | 1 · guide | resolve next zap target from current guide list and focus | 1 / 1 / 2 | 50 | W14, W17 | no | named GuideStore::zap_candidates() decision | playback/player_keys.rs:268,279 |
| 291 | 1 · window | Which window may mount the native route picker? | 1 / 1 / 1 | 49 | Q3 | no | Keep the main non-PiP constraint in the Cast view host contract | screens/airplay.rs:52 |
| 293 | 1 · host | Is outbound casting allowed on this form factor? | 1 / 1 / 1 | 48 | W19 | yes | Fold !is_tv into CastPort::cast_available capability | stores/cast.rs:423 |
| 294 | 1 · host | Should cast discovery include AirPlay scanning? | 1 / 1 / 1 | 48 | W19 | yes | Expose named CastPort::airplay_scan_enabled() combining platform and setting | stores/cast.rs:511 |
| 295 | 1 · host | Should cast failure suggest Linux firewall setup? | 1 / 1 / 1 | 48 | W19 | yes | Move Linux firewall hint eligibility into CastPort::firewall_hint_for_error | stores/cast.rs:1348 |
| 296 | 1 · favorites_editor | Does Back leave from the current rail root? | 1 / 1 / 1 | 47 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:80 |
| 297 | 1 · favorites_editor | Which surface or visible layer owns Back? | 1 / 1 / 1 | 47 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:165 |
| 298 | 1 · recordings | Which active surface owns this key? | 1 / 1 / 1 | 47 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:52 |
| 299 | 1 · search | Which active surface owns this key? | 1 / 1 / 1 | 47 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:100 |
| 300 | 1 · desktop | Does Back leave from the current rail root? | 1 / 1 / 1 | 46 | Q2 | no | Share a shell-local Back target between handler installation and dispatch | shell/back.rs:93 |
| 301 | 1 · desktop | Which surface or visible layer owns Back? | 1 / 1 / 1 | 46 | Q2 | no | Preserve cross-layer precedence in shell. derive one scoped Back target before dispatch | shell/back.rs:312 |
| 302 | 1 · multiview | Which active surface owns this key? | 1 / 1 / 1 | 46 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:101 |
| 321 | 1 · play_bar | When may the AirPlay route detector run? | 1 / 1 / 1 | 42 | Q3 | no | Inject play-bar visibility into the Cast detector query | screens/airplay.rs:74 |
| 322 | 1 · device | Which list editing interaction does the host support? | 1 / 1 / 1 | 41 | W47 | yes | Keep the existing named interaction capability stable during the edit | ui.rs:50 |
| 323 | 1 · host | Request Android notification permission after scheduling recording | 1 / 1 / 1 | 41 | W28 | yes | Make request_notification_permission() a no-op off Android instead of branching on is_android in store | stores/recordings.rs:597 |
| 324 | 1 · player | Close parental content session on VOD back only when no VOD is playing | 1 / 1 / 1 | 41 | W26,W27 | yes | Coordinate parental content lifetime in playback/navigation owner | stores/vod.rs:824 |
| 325 | 1 · player | Close parental content session on VOD close only when no VOD is playing | 1 / 1 / 1 | 41 | W26,W27 | yes | Coordinate parental content lifetime in playback/navigation owner instead of VodStore polling vod_playing_none | stores/vod.rs:813 |
| 326 | 1 · organization | Does the Guide order draft still describe the current visible list? | 1 / 1 / 2 | 41 | Q17 | no | Bind scope and current Guide keys to the existing draft invalidation operation, Keep the ordered keys tied to the draft scope used for invalidation | guide/grid.rs:81,86 |
| 327 | 1 · player | Ignore EOF event if episode is no longer the active VOD key | 1 / 1 / 1 | 41 | W27,Q5 | no | Session ownership check at EOF | stores/vod.rs:1531 |
| 328 | 1 · player | Route authorized autoplay to fullscreen playback vs details selection | 1 / 1 / 1 | 41 | W27 | no | Surface routing query after async check | stores/vod.rs:1598 |
| 329 | 1 · player | Route episode-end continuation based on fullscreen vs details surface | 1 / 1 / 1 | 41 | W27 | no | Surface routing query on player/view | stores/vod.rs:1542 |
| 330 | 1 · player | Skip parental PIN when opening details for currently playing VOD item | 1 / 1 / 1 | 41 | W26,Q9 | no | Player identity check for already-authorized VOD playback | stores/vod.rs:1298 |
| 331 | 1 · player | Verify ended episode still owns active playback before autoplay advance | 1 / 1 / 1 | 41 | W27,Q5 | no | Session ownership check across async parental check | stores/vod.rs:1518 |
| 332 | 1 · runtime | Does this elapsed program qualify for archive playback? | 1 / 1 / 1 | 41 | W16 | no | Keep this named archive affordance and pass tested retention semantics from the schedule owner | ui.rs:58 |
| 333 | 1 · runtime | Restore Guide selection without overriding newer viewer input | 1 / 1 / 3 | 41 | Q17 | no | Preserve the combined-catalog distinction in the Guide restore operation, Preserve the current-catalog visibility predicate until viewer input claims the row | guide/lists.rs:539,540 |
| 334 | 1 · runtime | When may category preferences invalidate the current list? | 1 / 1 / 1 | 41 | Q17 | no | Keep startup catalog readiness coupled to the Guide restore transition | guide/lists.rs:820 |
| 335 | 1 · runtime | Which Sports candidates are still playable in the game Guide? | 1 / 1 / 2 | 41 | W33 | no | Keep channel visibility bound to the same catalog and candidate match, Keep the schedule read in the same lookup as channel and airing validation | guide/lists.rs:237,240 |
| 336 | 1 · settings | Restore Guide selection without overriding newer viewer input | 1 / 1 / 1 | 41 | Q17 | no | Pass the playlist-open setting into Guide restore policy along with its content and focus identities | guide/lists.rs:535 |
| 343 | 1 · device_sync | Which active surface owns this key? | 1 / 1 / 1 | 40 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:33 |
| 344 | 1 · guide | is browse autoplay temporarily held | 1 / 1 / 1 | 38 | W14 | yes | fold into GuideStore::browse_autoplay_policy() | playback/browse_playback.rs:184 |
| 345 | 1 · guide | is game guide active so browse autoplay pauses | 1 / 1 / 1 | 38 | W14, W37 | yes | named GuideStore::is_game_guide_active() decision. delete raw store lookup | playback/browse_playback.rs:179 |
| 346 | 1 · player | Capture previous pause state for cast failure rollback | 1 / 1 / 1 | 38 | W19,W20 | yes | Capture rollback snapshot via one player handoff_snapshot() hook | stores/cast.rs:1119 |
| 347 | 1 · player | Capture previous playback target for cast failure rollback | 1 / 1 / 1 | 38 | W19,W20 | yes | Capture rollback snapshot via one player handoff_snapshot() hook | stores/cast.rs:1118 |
| 348 | 1 · player | Does AirPlay lifecycle event belong to current main channel? | 1 / 1 / 3 | 38 | W19,W20 | yes | Pass AirPlay channel token into player owner or named matches_main_channel hook, Use named player matches_main_channel hook | stores/cast.rs:820,839,855 |
| 349 | 1 · player | Does main player still match interrupted cast channel? | 1 / 1 / 1 | 38 | W19,W20 | yes | Ask player a named matches_live_channel(target) decision hook | stores/cast.rs:431 |
| 350 | 1 · player | Does remote pause state differ from player pause state? | 1 / 1 / 1 | 38 | W20 | yes | Make handoff_set_paused idempotent inside player owner instead of pre-checking is_paused | stores/cast.rs:765 |
| 351 | 1 · player | Is local player already playing so return playback is skipped? | 1 / 1 / 1 | 38 | W21,Q3 | yes | Combine with L1620 into player handoff_return_if_idle(channel) command | stores/cast.rs:1633 |
| 352 | 1 · player | Is local player idle so pending cast stop may return locally? | 1 / 1 / 1 | 38 | W21,Q3 | yes | Ask player handoff_return_if_idle(channel) instead of pre-checking playing_channel | stores/cast.rs:1620 |
| 353 | 1 · player | Is player still on the same channel before stopping local playback? | 1 / 1 / 1 | 38 | W19,W20,Q4 | yes | Validate expected channel + parental target inside handoff_stop_local command | stores/cast.rs:1385 |
| 354 | 1 · player | Which channel is eligible to cast? | 1 / 1 / 2 | 38 | W19 | yes | Ask player a single castable_channel() decision hook instead of playing_channel + main_channel_target, Combine with playing_channel into one player castable_channel() hook | stores/cast.rs:444,445 |
| 355 | 1 · player | Which channel should local return playback tune? | 1 / 1 / 1 | 38 | W21 | yes | Pass return target via handoff_return or player query instead of raw main_channel_target | stores/cast.rs:684 |
| 356 | 1 · settings_screen | Close parental content session only if Settings screen is not open | 1 / 1 / 1 | 38 | W44,Q10 | yes | Have Settings/navigation coordinator own parental content lifecycle on overlay pop instead of polling settings_is_open | stores/epg_sources.rs:166 |
| 357 | 1 · cast | When may native AirPlay finish the captured choice? | 1 / 1 / 1 | 38 | Q3 | no | Keep pairing display separate from completion of the captured AirPlay choice | screens/airplay.rs:78 |
| 358 | 1 · cast | When may the AirPlay route detector run? | 1 / 1 / 2 | 38 | Q3 | no | Supply a Cast query with play-bar visibility as an input | screens/airplay.rs:74 |
| 359 | 1 · cast | Which menu-open command is delivered to the native overlay? | 1 / 1 / 1 | 38 | Q3 | no | Preserve the serial identity when projecting the open request | screens/airplay.rs:42 |
| 360 | 1 · cast | Which native owner is wired into the AirPlay overlay? | 1 / 1 / 1 | 38 | Q3 | no | Keep the native owner binding on the overlay | screens/airplay.rs:40 |
| 361 | 1 · cast | Which native owner is wired into the AirPlay picker? | 1 / 1 / 1 | 38 | Q3 | no | Keep the persistent native owner binding on the picker | screens/airplay.rs:69 |
| 362 | 1 · cast | Which window may mount the native route picker? | 1 / 1 / 1 | 38 | Q3 | no | Preserve native owner presence as part of picker admission | screens/airplay.rs:52 |
| 363 | 1 · host | May the current host offer Record now? | 1 / 1 / 1 | 38 | W28 | no | Keep the already named host capability and device projection in this owner | wiring/capabilities.rs:8 |
| 364 | 1 · guide_assign | Which active surface owns this key? | 1 / 1 / 1 | 37 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:84 |
| 365 | 1 · guide_repair | Which active surface owns this key? | 1 / 1 / 1 | 37 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:56 |
| 366 | 1 · parental | Which active surface owns this key? | 1 / 1 / 1 | 37 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:28 |
| 368 | 1 · host | Offer Device Sync button on first-run wizard | 1 / 1 / 1 | 36 | W03 | yes | Ambient crate::host::HAS_WORKERS in WizardStore. inject via WizardPort::sync_available() | stores/wizard.rs:224 |
| 369 | 1 · custom_groups | Which active surface owns this key? | 1 / 1 / 1 | 36 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:72 |
| 370 | 1 · guide | Reject recording menu dispatch if guide offset shifted | 1 / 1 / 1 | 36 | W28 | no | Validity check at menu dispatch | stores/menu.rs:2006 |
| 371 | 1 · guide | resolve archive airing time against guide clock | 1 / 1 / 1 | 36 | W25 | no | pass guide clock or move archive resolution helper | playback/archive_playback.rs:131 |
| 372 | 1 · host | Allow cycling press kind only when key supports hold press | 1 / 1 / 1 | 36 | W47 | no | Host key capability query | stores/remote_editor.rs:234 |
| 373 | 1 · host | Block playlist import actions when host lacks import workers | 1 / 1 / 1 | 36 | W03 | no | Host worker capability check | stores/wizard.rs:181 |
| 374 | 1 · host | Check whether captured key supports hold press | 1 / 1 / 1 | 36 | W47 | no | Host key capability query | stores/remote_editor.rs:189 |
| 375 | 1 · host | Check whether key supports hold press when editing binding | 1 / 1 / 1 | 36 | W47 | no | Host key capability query | stores/remote_editor.rs:230 |
| 376 | 1 · host | Include press-type field in focus traversal when host supports long press | 1 / 1 / 1 | 36 | W47 | no | Host input capability query | stores/remote_editor.rs:197 |
| 377 | 1 · host | Offer long-press binding field when host supports long press | 1 / 1 / 1 | 36 | W47 | no | Host input capability query | stores/remote_editor.rs:108 |
| 378 | 1 · player | Which focused guide target owns the next action? | 1 / 1 / 1 | 36 | W14 | no | Keep focus and original selection when dispatching. use an existing focused action where applicable | shell/input/guide_actions.rs:73 |
| 379 | 1 · rate_match | Which active surface owns this key? | 1 / 1 / 1 | 36 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:23 |
| 380 | 1 · updates | Which active surface owns this key? | 1 / 1 / 2 | 36 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:85,86 |
| 382 | 1 · host | Are background workers available for backup? | 1 / 1 / 1 | 35 | W09 | yes | Combine worker + picker availability in BackupPort::backup_offered | stores/backup.rs:241 |
| 383 | 1 · host | Can this host pick backup files? | 1 / 1 / 1 | 35 | W09 | yes | Replace host check with BackupPort::picks_files capability query | stores/backup.rs:233 |
| 384 | 1 · host | Does this host report dynamic picker readiness? | 1 / 1 / 1 | 35 | W09 | yes | Move Android-only picker reporting guard into BackupPort implementation | stores/backup.rs:267 |
| 387 | 1 · backup | Which active surface owns this key? | 1 / 1 / 1 | 35 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:37 |
| 388 | 1 · channels_list | which channel is selected in channels list for browse autoplay | 1 / 1 / 1 | 35 | W14 | no | named ChannelsListStore::selected_row() decision | playback/browse_playback.rs:31 |
| 389 | 1 · epg_sources | Which active surface owns this key? | 1 / 1 / 1 | 35 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:64 |
| 390 | 1 · favorites_editor | Which active surface owns this key? | 1 / 1 / 1 | 35 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:91 |
| 391 | 1 · host | Are background imports enabled for EPG source editing? | 1 / 1 / 1 | 35 | W05 | no | Host worker capability check at screen open | stores/epg_sources.rs:149 |
| 392 | 1 · playlists | Which active surface owns this key? | 1 / 1 / 1 | 35 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:80 |
| 393 | 1 · shared | how many concurrent streams does account allow for multiview | 1 / 1 / 1 | 35 | W24 | no | named Multiview/Runtime capacity query | playback/multiview.rs:89 |
| 394 | 1 · wizard | Which active surface owns this key? | 1 / 1 / 1 | 35 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:43 |

</details>

<details>
<summary>Other decision groups · 396–561</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 396 | 1 · cast | Does a cast or interrupted handoff own the transport key? | 1 / 1 / 4 | 34 | W17,W21 | yes | Expose separate cast dispatch decisions for PlayPause and Stop, preserving busy-only Stop | shell/input/player_actions.rs:13,20,26 |
| 397 | 1 · player | Stop playback when deleting currently playing recording | 1 / 1 / 1 | 34 | W29,W31 | yes | Expose player stop_if_playing_recording(id) command instead of reading playing_recorded then calling stop_playback | stores/recordings.rs:733 |
| 398 | 1 · player_windows | does an auxiliary player window currently own audio over multiview | 1 / 1 / 1 | 34 | Q2, W23, W24 | yes | named PlayerWindowsStore::owns_audio_for_surface(surface) decision | playback/multiview.rs:199 |
| 399 | 1 · player_windows | should multiview listen command reclaim audio from player window | 1 / 1 / 2 | 34 | Q2, W23, W24 | yes | combined PlayerWindowsStore::reclaim_audio_to_main() command | playback/multiview.rs:515,521 |
| 404 | 1 · player | Hide Play action when recording is already playing | 1 / 1 / 1 | 34 | W29 | no | Player state read for recording row actions | stores/recordings.rs:683 |
| 405 | 1 · player | Identify currently playing live channel for record-now | 1 / 1 / 1 | 34 | W28 | no | Player live channel read for W28 | stores/recordings.rs:451 |
| 406 | 1 · player | Identify currently playing live channel for recording control | 1 / 1 / 1 | 34 | W28 | no | Player live channel read for W28 | stores/recordings.rs:378 |
| 407 | 1 · player | cast-pause-fallback | 1 / 1 / 1 | 34 | Q1 | no | Pass local_paused from PlaybackFacts/caller into CastStore pause calculation instead of reverse root::cast -&gt; root::player lookup | root/cast.rs:90 |
| 408 | 1 · player_windows | which surfaces are occupied by open player windows | 1 / 1 / 1 | 34 | Q2, W23, W24 | no | named PlayerWindowsStore::occupied_surfaces() query | playback/multiview.rs:134 |
| 410 | 1 · backup | Show pending-restore warning when confirming restore settings action | 1 / 1 / 1 | 33 | W09 | yes | Move restore-pending confirmation policy into BackupStore::restore_confirmation_state() | stores/settings_screen.rs:1284 |
| 411 | 1 · backup | Pass backup picker availability into diagnostics export | 1 / 1 / 1 | 33 | W48 | no | Capability argument to diagnostics command | stores/settings_screen.rs:1730 |
| 412 | 1 · guide_inspect | Which active surface owns this key? | 1 / 1 / 1 | 33 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:60 |
| 413 | 1 · quit_confirm | Which active surface owns this key? | 1 / 1 / 1 | 33 | Q2 | no | Keep shell input precedence. pass feature outcomes or classify input once | shell/overlays.rs:21 |
| 415 | 1 · search | Does this Search field still own the editing transition? | 1 / 1 / 2 | 32 | Q17 | yes | Give Search named Begin and End operations that validate edit phase | screens/search_view.rs:240,248 |
| 416 | 1 · search | Is this Search edit different from current text? | 1 / 1 / 1 | 32 | Q17 | yes | Have the Search change-query operation compare the current text | screens/search_view.rs:231 |
| 418 | 1 · search | Which Search results should scroll into view? | 1 / 1 / 2 | 32 | Q17 | no | Keep scroll geometry local and consume coherent Search focus and tab | screens/search_view.rs:408,413 |
| 419 | 1 · search | dismiss search picker before multiview picker on back/collapse | 1 / 1 / 1 | 32 | W24, W35 | no | idempotent SearchStore::dismiss_picker_if_open() command | playback/multiview/lifecycle.rs:172 |
| 420 | 1 · settings | Does this host support the enabled Sports feature? | 1 / 1 / 1 | 32 | W38 | no | Keep the unsupported-host and explicit opt-in decision centralized here | host.rs:52 |
| 425 | 1 · runtime_schedule | Which saved picture setting applies to this surface? | 1 / 1 / 1 | 31 | Q2 | no | Keep source-incarnation identity tied to the window's player | wiring/navigation.rs:73 |
| 426 | 1 · shared | Capture shown playlist IDs and incarnations before PIN-guarded EPG clear/update | 1 / 1 / 1 | 31 | W45,Q12 related #962 | no | Required identity capture for W45 across PIN wait | stores/settings_screen.rs:1507 |
| 427 | 1 · shared | Pass currently shown source to EPG sources manager | 1 / 1 / 1 | 31 | W05 | no | Target selection for epg.manage_sources | stores/settings_screen.rs:1733 |
| 429 | 1 · runtime | Is network casting offered? | 1 / 1 / 1 | 30 | Q3 | yes | Ask Cast for the effective offer including network capability | root/play_bar.rs:331 |
| 437 | 1 · discovery_cache | Does the discovered route belong to the current network? | 1 / 1 / 1 | 29 | W20,W21 | yes | Reuse the host topology validator with the captured generation before admitting the route | host/native/casting.rs:406 |
| 440 | 1 · cast_configuration | May this route use the direct provider path? | 1 / 1 / 1 | 29 | W20,W21 | no | Keep direct-path selection with platform cast admission | host/native/casting.rs:431 |
| 441 | 1 · cast_session | Which output volume can this receiver control? | 1 / 1 / 1 | 29 | W20 | no | Use the receiver's output capability and preserve mute/volume transport semantics | host/native/casting.rs:1108 |
| 442 | 1 · receiver | Does this event still belong to the current playback or catalog? | 1 / 1 / 1 | 29 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | host/native/casting.rs:411 |
| 443 | 1 · receiver | May this route use the direct provider path? | 1 / 1 / 1 | 29 | W20,W21 | no | Keep direct-path selection with platform cast admission | host/native/casting.rs:429 |
| 444 | 1 · receiver | Which relay format may this receiver load? | 1 / 1 / 1 | 29 | W20,W21 | no | Keep the host protocol mapping and explicit format fallback | host/native/casting.rs:421 |
| 445 | 1 · receiver_route | May this receiver appear as a selectable route? | 1 / 1 / 3 | 29 | W20 | no | Keep the platform route capability selection with host discovery | host/native/casting.rs:539,540,546 |
| 446 | 1 · receiver_route | Which discovery generation owns the route being forgotten? | 1 / 1 / 1 | 29 | W20 | no | Keep a matching discovered client and route through live mode changes | host/native/casting.rs:358 |
| 447 | 1 · receiver_transport | May this route use the direct provider path? | 1 / 1 / 1 | 29 | W20,W21 | no | Keep direct-path selection with platform cast admission | host/native/casting.rs:442 |
| 448 | 1 · shared | is playlist catalog loaded so browse autoplay can run | 1 / 1 / 1 | 29 | W14 | no | stable readiness fact. fold with autoplay policy | playback/browse_playback.rs:178 |
| 449 | 1 · source | Which relay format may this receiver load? | 1 / 1 / 2 | 29 | W20,W21 | no | Keep the host protocol mapping and explicit format fallback | host/native/casting.rs:422 |
| 450 | 1 · sports_tune | suppress recovery retry while sports tune is staged on main | 1 / 1 / 1 | 29 | Q4, W15 | no | named SportsTune decision (already narrow) | playback/player/recover.rs:94 |
| 453 | 1 · current_schedule | Does this event still belong to the current playback or catalog? | 1 / 1 / 2 | 27 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | wiring/runtime_events.rs:187,202 |
| 454 | 1 · guide | Capture current guide minute for record-now origin | 1 / 1 / 1 | 27 | W28 | no | Guide time lookup for W28 | stores/recordings.rs:456 |
| 455 | 1 · guide | Is origin currently live for recording menu action? | 1 / 1 / 1 | 27 | W28 | no | Guide airing check for W28 | stores/recordings.rs:543 |
| 456 | 1 · guide | Is the origin airing currently live for direct recording? | 1 / 1 / 1 | 27 | W28 | no | Guide airing check for recording eligibility | stores/recordings.rs:365 |
| 457 | 1 · guide | Read current guide minute to decide recording menu action | 1 / 1 / 1 | 27 | W28 | no | Guide time lookup for W28 | stores/recordings.rs:542 |
| 458 | 1 · guide | Read current guide minute to validate details recording | 1 / 1 / 1 | 27 | W28 | no | Guide time lookup for W28 | stores/recordings.rs:369 |
| 459 | 1 · parental | Resolve channel target for hide-channel dispatch | 1 / 1 / 1 | 27 | W41 | no | Target identity lookup | stores/menu.rs:2171 |
| 460 | 1 · parental | Resolve channel target to open custom-group copy editor | 1 / 1 / 1 | 27 | W41 | no | Target identity lookup | stores/menu.rs:2322 |
| 461 | 1 · previous_schedule | Does this event still belong to the current playback or catalog? | 1 / 1 / 1 | 27 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | wiring/runtime_events.rs:186 |
| 466 | 1 · library | Resolve incarnations for shown playlists before EPG clear/update | 1 / 1 / 1 | 26 | W45,Q12 related #962 | no | Required identity capture for W45 across PIN wait | stores/settings_screen.rs:1508 |
| 467 | 1 · library | Verify playlist identity before applying playlist setting effect | 1 / 1 / 1 | 26 | Q12 | no | Identity validation across wait | stores/settings_screen.rs:580 |
| 468 | 1 · vpn | Check whether VPN is busy/blocked before toggling | 1 / 1 / 1 | 26 | W44 related #962 | no | VPN state check for toggle command | stores/settings_screen.rs:1473 |
| 469 | 1 · vpn | Hide or adjust VPN settings rows based on current VPN state | 1 / 1 / 1 | 26 | W44 | no | VPN state projection for settings offer policy | stores/settings_screen.rs:256 |
| 478 | 1 · backup | Can the host offer or deliver a diagnostic export? | 1 / 1 / 1 | 25 | W10 | yes | Reuse diagnostics capability without erasing the native delivery fallback or user Cancel | wiring/settings_offer.rs:385 |
| 479 | 1 · shared | Is combined multi-playlist view active for menu actions? | 1 / 1 / 1 | 25 | W41 | yes | Ask the menu port for the available management target with its current source | stores/menu.rs:475 |
| 480 | 1 · shared | Resolve management source for Recent list | 1 / 1 / 1 | 25 | W41 | yes | Combine with combined_active into MenuPort::management_source(list) | stores/menu.rs:554 |
| 481 | 1 · shared | Resolve owning source for channel in single-playlist view | 1 / 1 / 1 | 25 | W41 | yes | Combine with combined_active/combined_owner into MenuPort::resolve_channel_scope | stores/menu.rs:540 |
| 486 | 1 · guide | which guide channel earns preview watch time | 1 / 1 / 1 | 25 | Q6, W14, W42 | no | named GuideStore::focused_live_channel() decision | playback/player/watch_time.rs:78 |
| 488 | 1 · parental | Compute inverted block state for toggle_block | 1 / 1 / 1 | 24 | W26 | yes | Expose Parental::toggle_block(target) command instead of read-invert-write in VodStore | stores/vod.rs:1643 |
| 489 | 1 · parental | Does resolved channel still match interrupted parental target? | 1 / 1 / 1 | 24 | W19,W20 | yes | Combine channel + parental target identity check in playback hook | stores/cast.rs:435 |
| 490 | 1 · parental | Is player still on the same channel before stopping local playback? | 1 / 1 / 1 | 24 | W19,W20,Q4 | yes | Validate expected channel + parental target inside handoff_stop_local command | stores/cast.rs:1386 |
| 491 | 1 · recordings | May an earlier delete choice still confirm this recording? | 1 / 1 / 1 | 24 | Q17 | yes | Verify that the existing confirm_delete and confirmed_job guard covers the view comparison before removing it | screens/recordings_view/rows.rs:329 |
| 492 | 1 · multiview | Which surface may take the audio selection? | 1 / 1 / 1 | 24 | Q2 | no | Keep this cross-window routing in its owning audio dispatcher | wiring/listen.rs:21 |
| 493 | 1 · parental | Block opening external trailer when VOD item is parentally blocked | 1 / 1 / 1 | 24 | W26 | no | Parental content gate before opening trailer | stores/vod.rs:1670 |
| 494 | 1 · parental | Build item parental target for VOD playback authorization | 1 / 1 / 1 | 24 | W27 | no | Parental target identity helper | stores/vod.rs:1397 |
| 495 | 1 · parental | Build parental target for VOD details access check | 1 / 1 / 1 | 24 | W26 | no | Parental target identity helper | stores/vod.rs:1302 |
| 496 | 1 · parental | Build parental target for VOD playback retry | 1 / 1 / 1 | 24 | W27 | no | Parental target identity helper | stores/vod.rs:1192 |
| 497 | 1 · parental | Build parental target for block toggle | 1 / 1 / 1 | 24 | W26 | no | Parental target identity helper | stores/vod.rs:1644 |
| 498 | 1 · parental | Build series parental target for episode playback authorization | 1 / 1 / 1 | 24 | W27 | no | Parental target identity helper | stores/vod.rs:1396 |
| 499 | 1 · parental | Identify parental target for channel being cast | 1 / 1 / 1 | 24 | W19 | no | Include parental target in plan_channel result instead of separate hook | stores/cast.rs:1111 |
| 500 | 1 · parental | Suppress VOD preview metadata when item is parentally blocked | 1 / 1 / 1 | 24 | W26 | no | Parental content gate on preview | stores/vod.rs:698 |
| 506 | 1 · chrome | Should key seeking bypass a hidden play bar? | 1 / 1 / 1 | 22 | W47 | yes | Pass the Chrome input decision into the relevant control hook | playback/seek.rs:250 |
| 514 | 1 · multiview | is interrupted surface an active multiview tile | 1 / 1 / 2 | 22 | W24 | no | named MultiviewStore::surface_is_active_tile(surface) | playback/interruption.rs:25,26 |
| 515 | 1 · native_window | Is the hidden main window visible again? | 1 / 1 / 1 | 22 | W50 | no | Keep window callback and own close intent coupled | shell/desktop.rs:84 |
| 523 | 1 · library | Check whether channel has stored identity for rename/reset | 1 / 1 / 1 | 20 | W41 | no | Library identity check for channel edit menu rows | stores/menu.rs:711 |
| 524 | 1 · library | Resolve owning source for channel in combined view | 1 / 1 / 1 | 20 | W41 | no | Library ownership lookup for channel scope | stores/menu.rs:531 |
| 525 | 1 · library | Resolve stored channel ID for rename dispatch | 1 / 1 / 1 | 20 | W41 related #959 | no | Library identity lookup for channel rename | stores/menu.rs:2148 |
| 526 | 1 · library | Resolve stored channel ID for reset-name dispatch | 1 / 1 / 1 | 20 | W41 related #959 | no | Library identity lookup for channel name reset | stores/menu.rs:2162 |
| 527 | 1 · library | Snapshot playlists to capture identity for menu actions | 1 / 1 / 1 | 20 | W41,Q12 related #959 | no | Captures playlist incarnation snapshot for menu lifetime | stores/menu.rs:482 |
| 528 | 1 · library | Snapshot playlists to capture incarnation for group options menu | 1 / 1 / 1 | 20 | W41,Q12 related #959 | no | Identity capture across menu lifetime | stores/menu.rs:899 |
| 529 | 1 · shared | Which focused guide target owns the next action? | 1 / 1 / 1 | 19 | W14 | no | Keep focus and original selection when dispatching. use an existing focused action where applicable | shell/input/guide_actions.rs:16 |
| 530 | 1 · library | Which playlist command has enough eligible sources? | 1 / 1 / 1 | 17 | W01,W02,W04 | yes | Reuse a named playlist availability query that owns count and enabled-state facts | wiring/settings_offer.rs:403 |
| 531 | 1 · runtime_playlist | Which playlist command has enough eligible sources? | 1 / 1 / 2 | 17 | W01,W02,W04 | yes | Reuse a named playlist availability query that owns count and enabled-state facts | wiring/settings_offer.rs:412,421 |
| 532 | 1 · settings | Should cast discovery include AirPlay scanning? | 1 / 1 / 1 | 17 | W19 | yes | Expose named CastPort::airplay_scan_enabled() combining platform and setting | stores/cast.rs:511 |
| 533 | 1 · settings | Should selecting AirPlay show the firewall notice first? | 1 / 1 / 2 | 17 | W19 | yes | Replace two raw flags with CastPort::needs_airplay_firewall_notice() | stores/cast.rs:712,714 |
| 534 | 1 · settings | Which playlist command has enough eligible sources? | 1 / 1 / 1 | 17 | W01,W02,W04 | yes | Reuse a named playlist availability query that owns count and enabled-state facts | wiring/settings_offer.rs:427 |
| 535 | 1 · library | Build available VOD source tabs from library sources | 1 / 1 / 1 | 17 | W26 | no | Library source list for VOD browser | stores/vod.rs:634 |
| 536 | 1 · settings | Decide whether to autoplay next episode on EOF | 1 / 1 / 1 | 17 | W27 | no | Settings preference for autoplay | stores/vod.rs:1541 |
| 537 | 1 · settings | Initialize VOD browser sort order from saved setting | 1 / 1 / 1 | 17 | W26 | no | Settings preference read at open | stores/vod.rs:792 |
| 538 | 1 · backup | Can startup recovery pick a backup file? | 1 / 1 / 1 | 16 | W10 | yes | Keep restore-open capability distinct from export delivery | shell/startup_view.rs:116 |
| 539 | 1 · shared | Pass favorites set to rank/filter search results | 1 / 1 / 1 | 16 | W35 | no | Favorites set input to search query | stores/search.rs:422 |
| 540 | 1 · shared | Tag program search index build with current catalog data version | 1 / 1 / 1 | 16 | W35,Q17 | no | Catalog version check for async index validity | stores/search.rs:377 |
| 543 | 1 · external_player | Does an external session own Stop? | 1 / 1 / 1 | 15 | W17 | no | Keep cross-transport dispatcher and existing cast/external precedence | shell/input/player_actions.rs:28 |
| 544 | 1 · runtime_reminders | Does the notification still identify the same saved Sports event? | 1 / 1 / 2 | 14 | W39 | yes | Ask the reminder owner to match the saved key and event before publication | wiring/runtime_events/sports_reminders.rs:288,312 |
| 545 | 1 · runtime_reminders | May Sports reminders run or open in this window? | 1 / 1 / 1 | 14 | W39 | yes | Reuse a wiring-local availability check with current settings and the relevant window lifetime | wiring/runtime_events/sports_reminders.rs:116 |
| 546 | 1 · runtime_sports | Does the notification still identify the same saved Sports event? | 1 / 1 / 1 | 14 | W39 | yes | Ask the reminder owner to match the saved key and event before publication | wiring/runtime_events/sports_reminders.rs:307 |
| 548 | 1 · sports_tune | has current sports airing ended | 1 / 1 / 1 | 14 | W15 | no | clock read for airing expiry | playback/player/airing.rs:92 |
| 551 | 1 · airplay_view | When may native AirPlay finish the captured choice? | 1 / 1 / 1 | 13 | Q3 | no | Preserve the choice serial and admission outcome across native handoff | screens/airplay.rs:77 |
| 553 | 1 · backup | Enable file-picker step when host/backup picks files | 1 / 1 / 1 | 12 | W03 | no | Capability query at wizard open | stores/wizard.rs:201 |
| 554 | 1 · backup | Offer Restore Backup button on first-run wizard | 1 / 1 / 1 | 12 | W03,W09 | no | Capability query at first-run open | stores/wizard.rs:220 |
| 555 | 1 · chrome | Has the viewer completed double Back within its deadline? | 1 / 1 / 2 | 11 | W50 | yes | Combine deadline compare and consume/arm into the existing Chrome owner | shell/exit_confirmation.rs:30,50 |
| 556 | 1 · AVAudioSession | Has the receiver actually taken the video route? | 1 / 1 / 1 | 10 | W19,W20,W21 | no | Preserve separate video-route and audio-route evidence in the platform transport | host/native/apple_airplay.m:355 |
| 557 | 1 · chrome | Is this still the pending quit choice? | 1 / 1 / 1 | 10 | W50 | no | Keep key dispatch paired with the selected quit prompt | shell/desktop/quit_confirm.rs:59 |
| 558 | 1 · library | Does channel have a stored owning source for recording? | 1 / 1 / 1 | 10 | W28 | no | Library identity lookup for recording eligibility | stores/recordings.rs:336 |
| 559 | 1 · library | Resolve owning source for currently playing channel | 1 / 1 / 1 | 10 | W28 | no | Library identity lookup | stores/recordings.rs:379 |
| 561 | 1 · library | Load playlists to initialize playlist reorder session | 1 / 1 / 1 | 9 | W41 | no | Library snapshot at reorder open | stores/organization.rs:329 |

</details>

<details>
<summary>Other decision groups · 562–666</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 562 | 1 · library | Resolve playlist incarnation when opening organization editor | 1 / 1 / 1 | 9 | W41,Q12 related #959 | no | Identity capture at open | stores/organization.rs:449 |
| 563 | 1 · library | Verify playlist set and incarnations still match before saving order | 1 / 1 / 1 | 9 | Q12 | no | Identity validation across wait | stores/organization.rs:721 |
| 564 | 1 · runtime_schedule | May this schedule part contribute to the search index? | 1 / 1 / 1 | 9 | W35 | no | Keep zero-row short-circuit in the search index builder. preserve per-part identity | shell/ports/search.rs:123 |
| 565 | 1 · runtime_updater | Does the verified asset match the displayed update choice? | 1 / 1 / 1 | 9 | W13 | no | Keep exact version and asset identity validation before platform install | host/updates/package.rs:261 |
| 566 | 1 · backup | May foreign rows be added while restore is staged? | 1 / 1 / 1 | 8 | W10,W12 | yes | Gate import admission in the backup operation before starting foreign parsing | shell/ports/backup.rs:88 |
| 567 | 1 · guide_focus | Must this window retain an older guide page? | 1 / 1 / 2 | 8 | W34 | yes | Ask the Guide owner whether its visible window is still at now while preserving the per-surface hold | wiring/data/pages.rs:56 |
| 568 | 1 · vpn | May an active VPN permit this profile write? | 1 / 1 / 1 | 7 | W44 | yes | Keep profile-write exclusions and the existing recovery exception together | host/vpn.rs:191 |
| 569 | 1 · vpn_controller | Must VPN mode prevent direct network fallback? | 1 / 1 / 1 | 7 | W44 | yes | Keep protection decisions with the network route owner | host/native/credential_key/vpn/control.rs:368 |
| 570 | 1 · host_files | Must obsolete operating-system recorder registrations be retired? | 1 / 1 / 1 | 7 | W29 | no | Keep the launch marker and retry ownership in the host retirement path | host/native/recording_host.rs:29 |
| 571 | 1 · runtime_settings | May profile recovery proceed without writable storage? | 1 / 1 / 1 | 7 | W44 | no | Preserve profile recovery exception and parental final authority | host/vpn.rs:181 |
| 572 | 1 · runtime_settings | May the viewer disable VPN after storage loss? | 1 / 1 / 1 | 7 | W44 | no | Keep the disable-only storage recovery exception | host/vpn.rs:258 |
| 573 | 1 · settings | Should this host handle double Back? | 1 / 1 / 1 | 6 | W50 | yes | Keep user preference and host capability under the single exit-confirmation offer | shell/exit_confirmation.rs:23 |
| 574 | 1 · SPUUpdater | Does this signed update session still permit the native transition? | 1 / 1 / 1 | 6 | W13 | no | Keep version and current session at the Sparkle handoff. do not infer from dialog alone | host/updates/macos_sparkle.m:344 |
| 575 | 1 · bundle | Does this signed update session still permit the native transition? | 1 / 1 / 7 | 6 | W13 | no | Keep version and current session at the Sparkle handoff. do not infer from dialog alone | host/updates/macos_sparkle.m:34,35,36,37,38,39 |
| 576 | 1 · cast_session | Does this event still belong to the current playback or catalog? | 1 / 1 / 1 | 6 | Q5 | no | Retain explicit publication validity and verify captured identity in the final operation | host/native/casting/android.rs:322 |
| 577 | 1 · runtime_cast | May activation begin while cast owns a receiver? | 1 / 1 / 1 | 4 | W44 | yes | Compose VPN admission with runtime cast authority while retaining the existing refusal notice | shell/ports/settings/vpn.rs:272 |
| 578 | 1 · vpn | May a paused VPN refresh the subscription? | 1 / 1 / 1 | 4 | W44 | yes | Keep the blocked-network refusal at subscription admission | shell/ports/settings/vpn.rs:205 |
| 579 | 1 · vpn | Must VPN be disabled before deleting its profile? | 1 / 1 / 1 | 4 | W44 | yes | Combine disable-and-delete under the existing profile owner while preserving failure behavior | shell/ports/settings/vpn.rs:255 |
| 580 | 1 · host_device | Does this host have a usable export destination? | 1 / 1 / 1 | 4 | W48 | no | Keep host-only transport availability in diagnostics | host/diagnostics.rs:347 |
| 581 | 1 · store_write_batch | Does the web store need to persist this commit? | 1 / 1 / 2 | 4 | W50 | no | Preserve persistence-owner size and changed-chunk comparison plus existing acknowledgment | host/web/store.rs:115,116 |
| 582 | 1 · device | Which host interaction offers the alternate Guide action? | 1 / 1 / 3 | 3 | W47 | yes | Use one device capability for the inline Favorites affordance, Use one device capability for the long-press Favorites affordance, Use the same capability for reported form and native idiom fallback | kit/guide_appearance.rs:31,32,33 |
| 583 | 1 · navigation | Show app update notice only when no other overlay is open | 1 / 1 / 1 | 3 | W13 | yes | Move overlay-stack notice suppression into navigation/shell overlay coordinator | stores/updates.rs:571 |
| 584 | 1 · navigation | Trigger foreground update check when app-update overlay is topmost | 1 / 1 / 1 | 3 | W13 | yes | Notify UpdatesStore via explicit on_overlay_foreground() command from navigation instead of polling top_overlay | stores/updates.rs:765 |
| 585 | 1 · library | Capture playlist incarnation to detect replacement across EPG edits | 1 / 1 / 1 | 3 | W05,W06,Q12 | no | Required identity capture for W05/W06 write-time validation | stores/epg_sources.rs:145 |
| 586 | 1 · library | Close EPG sources screen if selected playlist incarnation changed | 1 / 1 / 1 | 3 | W05,Q12 | no | Write/session identity invariant check | stores/epg_sources.rs:182 |
| 587 | 1 · library | Verify playlist incarnation still matches before PIN-resumed edit | 1 / 1 / 1 | 3 | W05,Q12 | no | Identity invariant check across PIN wait | stores/epg_sources.rs:426 |
| 588 | 1 · library | Verify playlist incarnation still matches before executing EPG edit | 1 / 1 / 1 | 3 | W05,Q12 | no | Identity invariant check at dispatch | stores/epg_sources.rs:434 |
| 589 | 1 · vpn | Check whether VPN remains blocked after action | 1 / 1 / 1 | 3 | W44 | no | VPN action outcome check | stores/settings_screen/vpn.rs:689 |
| 590 | 1 · vpn | Decide whether pending VPN import replaces an existing profile | 1 / 1 / 1 | 3 | W44 | no | VPN import workflow state check | stores/settings_screen/vpn.rs:421 |
| 591 | 1 · vpn | Handle VPN blocked banner keys only while VPN is blocked | 1 / 1 / 1 | 3 | W44 | no | Input routing guard on VPN state | stores/settings_screen/vpn.rs:914 |
| 592 | 1 · device | May the host offer double-Back exit confirmation? | 1 / 1 / 2 | 2 | W47 | yes | Keep the platform and form-factor checks in the existing named input query | kit/input.rs:117 |
| 593 | 1 · airplay_bridge | Does the captured AirPlay bridge still own the transport? | 1 / 1 / 1 | 2 | W20,W21 | no | Keep bridge attachment and generation checks at the host boundary | host/native/apple_airplay/transport.rs:225 |
| 594 | 1 · sports | sports-score-privacy-setting | 1 / 1 / 1 | 80 | - | yes | Own scores-hidden policy on SportsStore::scores_hidden() instead of raw store.scores() == Hidden | root/sports_watch.rs:732 |
| 595 | 1 · sports | Close sports menu if refreshed sports panel is empty | 1 / 1 / 1 | 77 | - | no | Sports panel transition lookup | stores/menu.rs:1945 |
| 596 | 1 · sports | Look up sports row to answer channel question | 1 / 1 / 1 | 77 | - | no | Sports panel row lookup | stores/menu.rs:1386 |
| 597 | 1 · sports | Refresh sports menu rows after sports action | 1 / 1 / 1 | 77 | - | no | Sports panel transition lookup | stores/menu.rs:1933 |
| 598 | 1 · sports | Resolve sports row context for action dispatch | 1 / 1 / 1 | 77 | - | no | Sports panel row lookup | stores/menu.rs:1410 |
| 599 | 1 · settings_screen | sports-poll-surface-active | 1 / 1 / 1 | 72 | - | no | Pause sports polling while Settings screen is open | root/sports.rs:895 |
| 600 | 1 · player | Does the returning cast match the playing channel? | 1 / 1 / 1 | 65 | - | yes | Verify returned channel matches active playing channel before restoring pause | root/live_tune.rs:733 |
| 601 | 1 · player | sports-hub-preview-health | 1 / 1 / 1 | 63 | - | yes | Expose PlaybackFacts::is_preview_playing() instead of reading raw main().health signal | root/sports.rs:475 |
| 602 | 1 · play_bar | sports-poll-surface-active | 1 / 1 / 1 | 63 | - | no | Consolidate sports-active-surface predicate driving background polling | root/sports.rs:886 |
| 603 | 1 · guide | guide-focused-selection | 1 / 1 / 1 | 61 | - | yes | Read focused row/program/now via GuideFacts snapshot | root/live_tune.rs:365 |
| 604 | 1 · sports_watch | sports-poll-surface-active | 1 / 1 / 2 | 61 | - | no | Consolidate sports-active-surface predicate driving background polling, Include playing sports event's league in active poll set | root/sports.rs:885,901 |
| 605 | 1 · sports_watch | sports-details-routing | 1 / 1 / 1 | 60 | - | yes | Route Details button to sports event details when watching a sports event | root/play_bar.rs:449 |
| 606 | 1 · sports_watch | sports-live-games-control | 1 / 1 / 1 | 60 | - | yes | Enable LiveGames control only while a sports game plays | root/play_bar.rs:319 |
| 607 | 1 · search | sports-poll-surface-active | 1 / 1 / 2 | 60 | - | no | Pause sports polling while search is picking a non-sports target, Track search visibility for sports polling | root/sports.rs:929,939 |
| 608 | 1 · multiview | tune-pin-waiting-guard | 1 / 1 / 1 | 58 | - | yes | Verify multiview tile is still awaiting PIN before applying grant | root/live_tune.rs:1027 |
| 609 | 1 · panels | sports-banner-suppression | 1 / 1 / 1 | 56 | - | no | Hide ordinary zap banner when sports game is recognized | root/sports_watch.rs:306 |
| 610 | 1 · multiview | sports-verification-prompt-eligibility | 1 / 1 / 1 | 55 | - | no | Suppress verification prompt while multiview is open | root/sports_watch.rs:1254 |
| 611 | 1 · shared | live-target-source-id | 1 / 1 / 1 | 51 | - | yes | Resolve active playlist SourceId for non-combined live target | root/live_tune.rs:764 |
| 612 | 1 · player_windows | tune-pin-waiting-guard | 1 / 1 / 2 | 50 | - | yes | Identify secondary window id for PIN-wait check, Verify secondary window is still awaiting PIN before applying grant | root/live_tune.rs:1016,1023 |
| 613 | 1 · vod | back-destination-routing | 1 / 1 / 1 | 50 | - | yes | Route BackDestination for VOD playback | root/play_bar.rs:65 |
| 614 | 1 · player | Is there a channel for the favorite control? | 1 / 1 / 1 | 49 | - | yes | Enable Favorite/Details controls only when a channel is playing | root/play_bar.rs:317 |
| 615 | 1 · player | Which channel should Favorite toggle? | 1 / 1 / 1 | 49 | - | yes | Read playing channel to toggle favorite | root/play_bar.rs:682 |
| 616 | 1 · player | back-destination-routing | 1 / 1 / 1 | 49 | - | no | Expose PlaybackFacts::is_recorded() instead of reading raw player.recorded signal | root/play_bar.rs:62 |
| 617 | 1 · player | on-demand-replay-ready | 1 / 1 / 1 | 49 | - | no | Expose PlaybackFacts::can_replay_on_demand() instead of reading raw main().finished signal | root/play_bar.rs:272 |
| 618 | 1 · chrome | Rebuild Guide selection when favorites change | 1 / 1 / 1 | 46 | - | no | Keep Guide selection policy local and inject the input profile if consolidating the caller | guide/lists.rs:459 |
| 619 | 1 · shared | sports-hub-offered | 1 / 1 / 1 | 45 | - | yes | Check whether library catalog is shown before offering Sports hub | root/sports.rs:67 |
| 620 | 1 · shared | sports-search-return-guard | 1 / 1 / 1 | 45 | - | yes | Guard search return when neither exploring nor showing a library catalog | root/sports.rs:574 |
| 621 | 1 · player | Choose playing channel when opening menu in fullscreen | 1 / 1 / 1 | 44 | - | yes | Pass resolved menu origin from shell/guide caller instead of pulling playback_context | stores/menu.rs:1106 |
| 624 | 1 · settings_screen | popup-dismiss-before-action | 1 / 1 / 1 | 43 | - | no | Close open Settings screen before starting playlist reorder | root/organization.rs:249 |
| 625 | 1 · menu | sports-record-details-context | 1 / 1 / 1 | 42 | - | yes | Detect whether sports record was triggered from fullscreen program details | root/recordings.rs:86 |
| 626 | 1 · player | Is there a channel for audio offset? | 1 / 1 / 1 | 42 | - | yes | Check playing channel presence for AudioOffset control | root/panels.rs:241 |
| 627 | 1 · player | on-demand-vod-active | 1 / 1 / 1 | 42 | - | no | Expose PlaybackFacts::is_vod() instead of reading raw player.vod signal | root/panels.rs:85 |
| 628 | 1 · organization | Which Guide row action applies while ordering? | 1 / 1 / 2 | 41 | - | yes | Dispatch the row intent with current order state resolved by the organization owner | guide/grid/channel.rs:112,162 |
| 629 | 1 · runtime | Which VOD destinations should the Guide offer? | 1 / 1 / 3 | 41 | - | yes | Ask the catalog whether enabled playlists are all M3U, Return the enabled-playlist live-only capability with library facts | guide/lists.rs:142,144 |
| 630 | 1 · runtime | Which built-in groups should the Guide offer? | 1 / 1 / 1 | 41 | - | yes | Pass a combined-catalog capability to the existing shared visibility helper | guide/lists.rs:176 |
| 631 | 1 · runtime | Which groups must be rebuilt when favorites change? | 1 / 1 / 1 | 41 | - | yes | Expose whether a group follows favorites and keep Guide selection effects local | guide/lists.rs:448 |
| 632 | 1 · settings | Which built-in groups should the Guide offer? | 1 / 1 / 1 | 41 | - | yes | Keep the shared category-preference query and use it for display and revalidation | guide/lists.rs:163 |
| 634 | 1 · organization | Does the program layer own pointer input during ordering? | 1 / 1 / 1 | 41 | - | no | Keep the draft flag next to the Guide layer’s hit-testing policy | guide/grid.rs:575 |
| 635 | 1 · organization | May the Guide update its normal visible-row range during ordering? | 1 / 1 / 1 | 41 | - | no | Keep the Guide range unchanged while a draft owns the rows | guide/grid.rs:221 |
| 636 | 1 · playback::browse_playback | sports-verified-listing-guard | 1 / 1 / 1 | 40 | - | yes | Suppress verified-live badge while pending zap targets another channel | root/sports.rs:122 |
| 637 | 1 · runtime | sports-hub-offered | 1 / 1 / 1 | 40 | - | yes | Pass fixture-provider capability into SportsStore at install | root/sports.rs:72 |
| 638 | 1 · schedule | sports-poll-interval | 1 / 1 / 1 | 40 | - | yes | Choose wall-clock vs fixture poll interval | root/sports.rs:859 |
| 639 | 1 · host | Include VPN profile sharing option in sync scope list? | 1 / 1 / 1 | 39 | - | yes | Ambient compile-time host flag. inject supported scopes via DeviceSyncPort if dynamic | stores/device_sync.rs:76 |
| 640 | 1 · organization | May the Guide open contextual controls during ordering? | 1 / 1 / 1 | 39 | - | yes | Use a named Guide ordering interaction query | guide/header.rs:238 |
| 642 | 1 · host | Choose initial touch vs pointer input mode by host platform | 1 / 1 / 2 | 36 | - | yes | Inject initial Input from host/composition instead of ambient crate::host constants | stores/chrome.rs:87 |
| 643 | 1 · guide | Capture guide offset to detect timeline shift while menu is open | 1 / 1 / 1 | 36 | - | no | Validity capture across menu lifetime | stores/menu.rs:877 |
| 644 | 1 · guide | Choose focused channel or empty-group menu on timeline context | 1 / 1 / 1 | 36 | - | no | Guide context read for timeline context menu | stores/menu.rs:1139 |
| 645 | 1 · guide | Choose focused guide channel and cursor when opening menu | 1 / 1 / 1 | 36 | - | no | Guide context read to select menu target | stores/menu.rs:1105 |
| 646 | 1 · guide | Hide stale menu rows when guide offset changed | 1 / 1 / 1 | 36 | - | no | Guide offset validity check | stores/menu.rs:1514 |
| 647 | 1 · guide | Invalidate menu when guide timeline offset shifts | 1 / 1 / 1 | 36 | - | no | Guide offset validity subscription | stores/menu.rs:1280 |
| 648 | 1 · guide | Offer missing-favorites actions when guide banner is active | 1 / 1 / 1 | 36 | - | no | Guide banner state check for missing-favorites menu rows | stores/menu.rs:753 |
| 649 | 1 · guide | Re-read guide cursor after tapping channel | 1 / 1 / 1 | 36 | - | no | Guide context read for open_at | stores/menu.rs:1131 |
| 650 | 1 · guide | Read current guide entry to resolve active menu list | 1 / 1 / 1 | 36 | - | no | Guide context read for list identity | stores/menu.rs:507 |
| 651 | 1 · guide | Read current guide minute to verify archive eligibility | 1 / 1 / 1 | 36 | - | no | Guide time read for archive playback dispatch | stores/menu.rs:2115 |
| 652 | 1 · guide | Read current guide minute when opening channel menu | 1 / 1 / 1 | 36 | - | no | Current guide time lookup | stores/menu.rs:1121 |
| 653 | 1 · guide | Read current guide time to classify live vs archive program rows | 1 / 1 / 1 | 36 | - | no | Guide time context for program action eligibility | stores/menu.rs:642 |
| 654 | 1 · guide | Read empty-group flag from guide context | 1 / 1 / 1 | 36 | - | no | Guide context check for empty group menu | stores/menu.rs:950 |
| 655 | 1 · guide | Read guide cursor before tapping channel | 1 / 1 / 1 | 36 | - | no | Guide context read for open_at | stores/menu.rs:1128 |
| 656 | 1 · guide | Reject menu dispatch if guide offset shifted | 1 / 1 / 1 | 36 | - | no | Validity check at menu dispatch | stores/menu.rs:1981 |
| 657 | 1 · guide | Restore guide focus only if channel is still in guide | 1 / 1 / 1 | 36 | - | no | Guide validity check on menu close | stores/menu.rs:1256 |
| 658 | 1 · host | Prefill wizard URL from development environment override | 1 / 1 / 1 | 36 | - | no | Dev/test port configuration read | stores/wizard.rs:339 |
| 659 | 1 · guide | Does the guide contain the channel? | 1 / 1 / 1 | 33 | - | yes | Expose GuideFacts::contains_channel(ch) instead of raw list_rc().row_of(ch) | root/menu.rs:63 |
| 660 | 1 · host | Are background workers available for guide inspection? | 1 / 1 / 1 | 33 | - | no | Host worker capability check at open | stores/guide_inspect.rs:188 |
| 661 | 1 · multiview | cast-availability-surface-guard | 1 / 1 / 1 | 32 | - | no | Share unobstructed-video check for cast/AirPlay availability | root/cast.rs:187 |
| 662 | 1 · panels | rate-match-dwell-suppression | 1 / 1 / 1 | 31 | - | yes | Pause rate-match dwell while player panels are shown | root/rate_match.rs:128 |
| 663 | 1 · recordings | Which recording should scroll into view? | 1 / 1 / 1 | 31 | - | no | Keep the scrolling effect local and consume selected recording identity | screens/recordings_view.rs:309 |
| 664 | 1 · vod | Which VOD card should scroll into view? | 1 / 1 / 1 | 31 | - | no | Keep geometry in the view and use the VOD owner’s focus projection | screens/vod_view.rs:162 |
| 666 | 1 · guide | Which group initializes the picker? | 1 / 1 / 1 | 30 | - | yes | Resolve initial picker group from current guide list entry | root/multiview.rs:534 |

</details>

<details>
<summary>Other decision groups · 667–763</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 667 | 1 · multiview | sports-tile-still-mounted | 1 / 1 / 1 | 30 | - | yes | Verify existing multiview tile is still mounted before reusing surface | root/sports_tune.rs:60 |
| 668 | 1 · playback::multiview | back-destination-routing | 1 / 1 / 1 | 30 | - | yes | Compute BackDestination from playback/multiview/vod return state | root/play_bar.rs:59 |
| 669 | 1 · playback::on_demand | on-demand-replay-ready | 1 / 1 / 1 | 30 | - | yes | Expose PlaybackFacts::can_replay_on_demand() instead of active &amp;&amp; finished | root/play_bar.rs:271 |
| 670 | 1 · playback::pip | pip-control-offered | 1 / 1 / 1 | 30 | - | yes | Gate PiP button layout on pip::supported | root/play_bar.rs:376 |
| 671 | 1 · playback::seek | timeline-commit-guard | 1 / 1 / 1 | 30 | - | yes | Commit pending seek if one is active on Timeline press | root/play_bar.rs:734 |
| 673 | 1 · playback::multiview | play-bar-visibility-and-autohide | 1 / 1 / 1 | 30 | - | no | Keep play bar hidden while multiview grid is open | root/play_bar.rs:480 |
| 674 | 1 · player | rate-match-dwell-suppression | 1 / 1 / 1 | 29 | - | yes | Pause rate-match dwell while playback is paused | root/rate_match.rs:136 |
| 675 | 1 · player | rate-match-source-identity | 1 / 1 / 2 | 29 | - | yes | Distinguish live vs catch-up source key for display rate matching, Expose PlaybackFacts::rate_match_source() instead of reading raw stream token/key signals | root/rate_match.rs:70,74 |
| 676 | 1 · channels_list | Which row should the channel list scroll into view? | 1 / 1 / 1 | 29 | - | no | Keep the view scroll effect with geometry and consume store selection by content | screens/channels_view.rs:85 |
| 680 | 1 · player | Follow newly zapped playing channel in channel list | 1 / 1 / 1 | 28 | - | yes | Have zap command return or emit focused channel instead of re-reading playing_channel | stores/channels_list.rs:317 |
| 681 | 1 · player | Which channel should channel list focus on open? | 1 / 1 / 1 | 28 | - | yes | Pass initial focus channel explicitly to open(mode, initial_channel) | stores/channels_list.rs:218 |
| 682 | 1 · player | Avoid re-tuning already playing channel on select | 1 / 1 / 1 | 28 | - | no | Pass playing channel into select policy or let play_channel handle already-playing | stores/channels_list.rs:334 |
| 683 | 1 · backup | backup-picker-availability | 1 / 1 / 1 | 27 | - | yes | Expose BackupStore::can_export() instead of reading raw pickers().create | root/settings_screen.rs:65 |
| 684 | 1 · device | When must touch settle Guide columns before acting? | 1 / 1 / 1 | 27 | - | yes | Share the host gesture capability while preserving the settlement before action | guide/grid/channel.rs:159 |
| 685 | 1 · parental | Resolve parental target for block action dispatch | 1 / 1 / 1 | 27 | - | no | Parental target identity lookup | stores/menu.rs:2067 |
| 686 | 1 · parental | Resolve parental target for channel menu block action | 1 / 1 / 1 | 27 | - | no | Parental target identity lookup | stores/menu.rs:632 |
| 688 | 1 · guide | guide-pane-return | 1 / 1 / 1 | 26 | - | yes | Determine whether exiting inline order returns focus to Groups pane | root/organization.rs:229 |
| 691 | 1 · clock | When should the Guide header replace its shown program? | 1 / 1 / 1 | 25 | - | no | Keep the timer in Guide and use the injected clock | guide/header.rs:148 |
| 692 | 1 · shared | Are there enough visible favorites to offer reorder? | 1 / 1 / 1 | 25 | - | no | Eligibility check for favorites reorder menu item | stores/menu.rs:575 |
| 693 | 1 · multiview | Which channel should channel list focus on open? | 1 / 1 / 1 | 23 | - | yes | Pass initial focus channel explicitly to open(mode, initial_channel) instead of reading multiview/player hooks | stores/channels_list.rs:218 |
| 694 | 1 · playback::multiview | touch-zap-eligibility | 1 / 1 / 1 | 23 | - | yes | Disable touch-zap while multiview grid is open | root/panels.rs:288 |
| 695 | 1 · playback::pip | touch-zap-eligibility | 1 / 1 / 1 | 23 | - | yes | Disable touch-zap when PiP hides app UI | root/panels.rs:299 |
| 696 | 1 · settings | touch-zap-eligibility | 1 / 1 / 1 | 23 | - | yes | Read SWIPE_TO_ZAP via SettingsFacts | root/panels.rs:300 |
| 700 | 1 · guide | Advance channel list state machine against current guide list | 1 / 1 / 1 | 22 | - | no | Guide list input to ChannelList state machine | stores/channels_list.rs:381 |
| 701 | 1 · guide | Close channel list when visible guide groups become empty | 1 / 1 / 1 | 22 | - | no | Reacts to guide catalog becoming empty | stores/channels_list.rs:242 |
| 702 | 1 · guide | Resolve list when canceling group preview | 1 / 1 / 1 | 22 | - | no | Guide list lookup for preview rollback | stores/channels_list.rs:357 |
| 703 | 1 · guide | Resolve selected row to channel for context menu | 1 / 1 / 1 | 22 | - | no | Guide list lookup for row selection | stores/channels_list.rs:343 |
| 704 | 1 · guide | Snapshot guide channel list to initialize list cursor | 1 / 1 / 1 | 22 | - | no | Guide list snapshot needed for ChannelsList presentation model | stores/channels_list.rs:217 |
| 705 | 1 · guide | Sync group cursor against visible guide groups | 1 / 1 / 1 | 22 | - | no | Guide visible entries input to state machine | stores/channels_list.rs:395 |
| 706 | 1 · guide | Sync list state after group preview change | 1 / 1 / 1 | 22 | - | no | Guide list input after preview update | stores/channels_list.rs:386 |
| 707 | 1 · guide | Sync list state against current guide list | 1 / 1 / 1 | 22 | - | no | Guide list input to state machine | stores/channels_list.rs:394 |
| 708 | 1 · native_window | Must the main window be restored before showing it? | 1 / 1 / 1 | 22 | - | no | Keep this platform window action in the desktop adapter | shell/desktop.rs:273 |
| 709 | 1 · native_window | Would the player window remain reachable on present displays? | 1 / 1 / 2 | 22 | - | no | Keep this screen geometry policy in the desktop owner | shell/desktop.rs:337,345 |
| 711 | 1 · settings | playlist-order-preference | 1 / 1 / 1 | 20 | - | yes | Read via SettingsFacts/playlists store instead of ambient settings helper | root/menu.rs:347 |
| 712 | 1 · library | Offer missing-favorites actions when favorites list is empty | 1 / 1 / 1 | 20 | - | no | Library state check for missing-favorites menu rows | stores/menu.rs:746 |
| 713 | 1 · media | audio-routing-owner | 1 / 1 / 3 | 20 | - | no | Unify per-surface volume/mute/delay resolution behind MediaStore::surface_audio(surface) | root/player.rs:51,56,62 |
| 714 | 1 · settings | Select active playlist sort option in order menu | 1 / 1 / 1 | 20 | - | no | Settings sort choice read for menu selection | stores/menu.rs:1162 |
| 715 | 1 · chrome | Skip startup recordings probe when performance probe is active | 1 / 1 / 1 | 19 | - | no | Test/perf probe gate | stores/recordings.rs:317 |
| 716 | 1 · guide | Build channel list for selected group in favorites editor | 1 / 1 / 1 | 19 | - | no | Guide list construction at open | stores/favorites_editor.rs:154 |
| 717 | 1 · guide | Resolve target group list before opening favorites editor | 1 / 1 / 1 | 19 | - | no | Catalog list resolution at open | stores/favorites_editor.rs:147 |
| 718 | 1 · guide | Reuse current guide list when opening favorites editor on active group | 1 / 1 / 1 | 19 | - | no | Guide list lookup at open | stores/favorites_editor.rs:150 |
| 722 | 1 · settings | guide-browse-mode | 1 / 1 / 1 | 17 | - | yes | Read via SettingsFacts/typed preference instead of raw string == "preview" | root/channels_list.rs:42 |
| 723 | 1 · library | Resolve picked favorite key to playable channel | 1 / 1 / 1 | 17 | - | no | Catalog resolution for favorite pick | stores/chooser.rs:781 |
| 724 | 1 · settings | Disable panel auto-hide when assistive mode is enabled | 1 / 1 / 1 | 17 | - | no | Settings accessibility preference gating auto-hide timer | stores/panels.rs:184 |
| 725 | 1 · playback::multiview | surface-pause-routing | 1 / 1 / 1 | 16 | - | yes | Combine main pause and multiview tile pause for surface prop | root/player.rs:22 |
| 726 | 1 · playback::multiview | video-layout-mode | 1 / 1 / 1 | 16 | - | yes | Delegate surface layout rectangles to multiview when open | root/player.rs:204 |
| 727 | 1 · playback::pip | video-layout-mode | 1 / 1 / 1 | 16 | - | yes | Fill app viewport when PiP occupies the window | root/player.rs:197 |
| 728 | 1 · parental | Does the Parental layer own pointer input? | 1 / 1 / 1 | 16 | - | no | Keep pointer interception coupled to the same view that owns the overlay | screens/parental_view.rs:239 |
| 729 | 1 · parental | When should the native recovery field consume a focus request? | 1 / 1 / 2 | 16 | - | no | Keep acknowledgment and native focus effect local while observing the owner request, Snapshot the request generation at mount to avoid replaying an old request | screens/parental_view.rs:167,169 |
| 730 | 1 · parental | When should the native recovery field release focus? | 1 / 1 / 1 | 16 | - | no | Keep native blur tied to loss of store-owned focus | screens/parental_view.rs:178 |
| 731 | 1 · parental | Which parental control should scroll into view? | 1 / 1 / 1 | 16 | - | no | Keep scroll geometry in the view and use the store-owned focus index | screens/parental_view.rs:50 |
| 732 | 1 · playback::multiview | audio-routing-owner | 1 / 1 / 1 | 16 | - | no | Unify multiview tile audibility with MediaStore::surface_audio(surface) | root/player.rs:57 |
| 733 | 1 · chrome | rate-match-dwell-suppression | 1 / 1 / 1 | 14 | - | yes | Pause rate-match dwell during exit confirmation | root/rate_match.rs:139 |
| 734 | 1 · sports_tune | sports-tune-staged-guard | 1 / 1 / 1 | 14 | - | yes | Check whether a staged sports tune blocks guide reuse | root/live_tune/selection.rs:93 |
| 735 | 1 · shared | Compare live favorites order against draft | 1 / 1 / 1 | 14 | - | no | Favorites state for rebase comparison | stores/organization.rs:1344 |
| 736 | 1 · shared | Load ordered favorites keys for context reorder | 1 / 1 / 1 | 14 | - | no | Favorites order input for reorder session | stores/organization.rs:379 |
| 737 | 1 · shared | Pass current favorites order when loading organization items | 1 / 1 / 1 | 14 | - | no | Favorites input for item loading | stores/organization.rs:457 |
| 738 | 1 · shared | Read favorites order before applying edit | 1 / 1 / 1 | 14 | - | no | Favorites state for reorder edit | stores/organization.rs:886 |
| 739 | 1 · shared | Read favorites order before resetting to provider order | 1 / 1 / 1 | 14 | - | no | Favorites state for reset edit | stores/organization.rs:976 |
| 740 | 1 · shared | Reload items with current favorites order | 1 / 1 / 1 | 14 | - | no | Favorites state for reload | stores/organization.rs:1243 |
| 741 | 1 · shared | Reload items with current favorites order after edit finishes | 1 / 1 / 1 | 14 | - | no | Favorites state for reload | stores/organization.rs:1129 |
| 742 | 1 · backup | Enable file-picker playlist option in Playlists screen | 1 / 1 / 1 | 10 | - | no | Host/backup file picker capability read at open | stores/playlists.rs:205 |
| 743 | 1 · backup | Enable file-picker playlist option in settings picker | 1 / 1 / 1 | 10 | - | no | Host/backup file picker capability read at open | stores/playlists.rs:215 |
| 744 | 1 · backup | Enable file-picker playlist option in single-playlist screen | 1 / 1 / 1 | 10 | - | no | Host/backup file picker capability read at open | stores/playlists.rs:225 |
| 745 | 1 · updates | Does the release-notes panel own pointer input? | 1 / 1 / 1 | 10 | - | no | Keep hit testing with the mounted panel while the prompt owns input | screens/updates_view.rs:383 |
| 746 | 1 · playback::multiview | rate-match-dwell-suppression | 1 / 1 / 1 | 9 | - | yes | Suppress rate-match while multiview session is active | root/rate_match.rs:133 |
| 747 | 1 · playback::pip | rate-match-dwell-suppression | 1 / 1 / 1 | 9 | - | yes | Suppress rate-match while PiP fills app | root/rate_match.rs:132 |
| 748 | 1 · playback::player_windows | rate-match-dwell-suppression | 1 / 1 / 1 | 9 | - | yes | Suppress rate-match while auxiliary player windows are open | root/rate_match.rs:149 |
| 749 | 1 · settings | Adjust reorder keyboard handling when drag editing is enabled | 1 / 1 / 1 | 9 | - | no | Settings preference for reorder UX | stores/organization.rs:679 |
| 750 | 1 · host_accessibility | How long must panel controls remain available? | 1 / 1 / 2 | 8 | - | no | Keep the host accessibility floor combined with the panel timeout policy | wiring/settings_wiring.rs:98,100 |
| 751 | 1 · host_accessibility | How long must panel text remain readable? | 1 / 1 / 2 | 8 | - | no | Keep the host accessibility floor combined with the panel timeout policy | wiring/settings_wiring.rs:86,92 |
| 753 | 1 · player_windows | Is main window muted because another player window owns audio? | 1 / 1 / 1 | 6 | - | yes | Keep effective-mute derivation in audio/listen coordinator or expose named audio_focus_muted hook | stores/media.rs:78 |
| 754 | 1 · runtime | backup-restore-pending | 1 / 1 / 1 | 6 | - | yes | Expose via BackupPort instead of ambient runtime().restore_is_pending() | root/backup.rs:37 |
| 755 | 1 · settings | Should overlay channel list open in preview mode? | 1 / 1 / 1 | 5 | - | yes | Pass resolved ListMode at open call site or via settings decision helper | stores/channels_list.rs:208 |
| 756 | 1 · vpn | Read active VPN profile to include in device sync setup payload | 1 / 1 / 1 | 5 | - | yes | Ambient cross-owner call to shell::ports::vpn::select from stores/. inject VPN profile reader at composition | stores/device_sync/live.rs:70 |
| 757 | 1 · wiring | Can this device enter sync codes via text keyboard? | 1 / 1 / 1 | 5 | - | yes | Ambient wiring::device::host().form_factor. inject host capabilities into LiveDeviceSyncPort | stores/device_sync/live.rs:259 |
| 758 | 1 · wiring | Does this device support QR camera scanning? | 1 / 1 / 1 | 5 | - | yes | Ambient wiring::device::host(). inject host capabilities into LiveDeviceSyncPort | stores/device_sync/live.rs:263 |
| 759 | 1 · guide_inspect | Share cancel token from active guide inspection | 1 / 1 / 1 | 5 | - | no | Cancellation coordination with guide_inspect | stores/guide_repair.rs:242 |
| 760 | 1 · settings | Delay before previewing focused group | 1 / 1 / 1 | 5 | - | no | Settings-backed debounce duration | stores/channels_list.rs:420 |
| 761 | 1 · device | Does the host have raw tap and hold phases? | 1 / 1 / 1 | 2 | - | yes | Keep the existing named input query and its test-specific override | kit/input.rs:80 |
| 762 | 1 · device | Does the host require Android source-timestamp handling? | 1 / 1 / 1 | 2 | - | yes | Keep the explicit source timestamp capability used by the input tracker | kit/input.rs:93 |
| 763 | 1 · device | Which key profile applies to this host? | 1 / 1 / 1 | 2 | - | yes | Keep the stable host-derived profile with input policy | kit/input.rs:109 |

</details>

<details>
<summary>Other lateral targets · 53–268</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 53 | 3 · sports | store · Resolve Sports state or dispatch to the store | 24 / 5 / 26 | 94 | W37 | no | Break down by consumer action. Inject only panel, listing or playback operations at the relevant boundary | root/menu.rs:30,32,47 root/panels.rs:165 root/recordings.rs:117 root/sports_tune.rs:374 root/sports_watch.rs:222,339,365,494,522,536,553,657,716,731,831,856,1143,1183,1298,1610,1639,1763,1802,1889 |
| 54 | 3 · player | try_player · Resolve the current window player | 23 / 8 / 29 | 127 | Q2 | no | Capture existing Player handles at composition only. Preserve absent and retired windows | root/live_tune.rs:110,126,221,233,241,254,286,1099 root/live_tune/selection.rs:41,51,61,66,82,114 root/multiview.rs:39 root/panels.rs:85,89,98,106,129,217 root/pip.rs:25 root/play_bar.rs:61,140,144,270,322 root/rate_match.rs:68 root/sports.rs:474 |
| 55 | 3 · player | playback, playback_untracked · Determine playback kind for routing or display | 22 / 8 / 25 | 139 | Q2 | no | Use owner decisions specific to live, replay and archive cases. Do not share one blanket predicate | root/live_tune.rs:370 root/live_tune/selection.rs:52,75,88 root/panels.rs:38,76,124,224,292,417 root/play_bar.rs:137,258,311,417,426 root/rate_match.rs:74 root/recordings.rs:213 root/sports.rs:103 root/sports_watch.rs:67,335,612,619,718,1272,1555 |
| 56 | 3 · player | playing, playing_untracked · Identify the currently playing item | 20 / 12 / 24 | 145 | Q2 | no | Pass the active selection into existing view hooks. Keep dispatch rechecks | root/channels_list.rs:100,165 root/chooser.rs:30 root/guide.rs:106 root/live_tune.rs:371,733,931 root/live_tune/selection.rs:37 root/menu.rs:81 root/panels.rs:39,72,79,228,241,286 root/play_bar.rs:126,133,317,425,682 root/recordings.rs:217 root/search.rs:101 root/sports.rs:108 root/sports_tune.rs:1096 |
| 57 | 3 · guide | focus_now, focus_now_untracked · Resolve the focused guide identity at use | 14 / 10 / 17 | 128 | Q17 | no | Separate reactive focus projection from action-time selection capture | root/channels_list.rs:99,132 root/chooser.rs:32 root/menu.rs:239 root/multiview.rs:75 root/organization.rs:279 root/panels.rs:154 root/play_bar.rs:154,422,427 root/search.rs:131,139 root/sports.rs:127,799,824 root/sports_watch.rs:511,1274 |
| 58 | 3 · chrome | apply · Dispatch a window state transition | 13 / 11 / 15 | 141 | Q2 | no | Inject the existing mode dispatcher where already wired. Do not add a context lookup | root/guide.rs:42,135 root/live_tune.rs:407,748 root/organization.rs:218,254 root/panels.rs:305 root/play_bar.rs:195 root/recordings.rs:240 root/search.rs:105,154 root/sports.rs:356 root/sports_tune.rs:985 root/sports_watch.rs:946 root/vod.rs:48 |
| 60 | 3 · shared | guide_data · Resolve current guide content | 10 / 7 / 10 | 100 | Q18 | no | Provide feature-specific read projections, not a shared application context | root/guide.rs:51,174 root/menu.rs:235 root/multiview.rs:22 root/organization.rs:302 root/panels.rs:153 root/play_bar.rs:153,415 root/sports.rs:126,802 |
| 61 | 3 · player | surface · Choose the current player surface | 9 / 7 / 12 | 131 | Q2 | no | Bind surface-aware decisions at construction without caching a mutable selection | root/cast.rs:172 root/guide.rs:79 root/live_tune.rs:361,577 root/panels.rs:185,223,232,235 root/recordings.rs:212 root/sports.rs:66 root/sports_watch.rs:1561,1608 |
| 65 | 3 · panels | command · Send a panel transition | 8 / 5 / 10 | 111 | - | no | Inject panel dispatch where callbacks are already built. Keep ordered effects intact | root/channels_list.rs:162 root/live_tune.rs:752 root/organization.rs:217,253 root/play_bar.rs:76,251 root/sports_watch.rs:309,450,1508,1511 |
| 68 | 3 · panels | show_playing · Reveal playback feedback after a transition | 7 / 6 / 7 | 97 | Q4 | no | Keep acceptance and feedback separate. Supply an on-accepted callback per entry point | root/guide.rs:49 root/live_tune.rs:413 root/live_tune/selection.rs:164 root/search.rs:158 root/sports_tune.rs:989 root/sports_watch.rs:314,1812 |
| 70 | 3 · player | command · Dispatch a player action | 7 / 6 / 10 | 80 | Q2 | no | Separate per-window transport commands from publication changes | root/cast.rs:205,211,220 root/channels_list.rs:178,187 root/chrome.rs:179 root/live_tune.rs:719,735 root/pip.rs:32 root/sports_tune.rs:654 |
| 73 | 3 · guide | list_rc, list_rc_untracked · Resolve the selected guide list or entry | 6 / 5 / 7 | 79 | Q17 | no | Prefer an identity-bound guide selection operation, preserving fresh snapshots | root/channels_list.rs:78,92 root/favorites_editor.rs:17 root/live_tune.rs:420 root/menu.rs:56,63 root/organization.rs:190 |
| 74 | 3 · player | paused · Check local pause state | 5 / 5 / 5 | 67 | Q2 | no | Keep local pause distinct from effective cast pause. Supply reactive reads where necessary | root/cast.rs:90 root/panels.rs:77 root/pip.rs:23 root/play_bar.rs:138 root/rate_match.rs:136 |
| 83 | 3 · shared | settings_version · Observe individual owner revisions | 4 / 4 / 5 | 85 | Q18 | no | Keep the three invalidation clocks separate | root/menu.rs:237 root/panels.rs:37,53 root/settings_screen.rs:111 root/sports.rs:774 |
| 85 | 3 · live_tune | TuneId::is_main · Determine which surface owns a tune | 4 / 1 / 6 | 54 | Q2 | no | Keep this value-type method local to the identity. Moving its call alone saves no lookup | root/sports_tune.rs:302,308,325,461,603,625 |
| 89 | 3 · sports_watch | watch_guide_listing · Admit a specific sports listing | 3 / 3 / 3 | 111 | Q4 | no | Inject the scoped listing action with its original identity | root/live_tune.rs:391 root/menu.rs:96 root/sports.rs:1376 |
| 90 | 3 · cast | store · Cast eligibility and receipt of a refusal | 3 / 3 / 3 | 60 | Q1 | no | Retain distinct offer, routing and refusal paths. See §12.5 | root/chooser.rs:42 root/play_bar.rs:515 root/player.rs:130 |
| 92 | 3 · shared | library_version · Observe individual owner revisions | 3 / 3 / 3 | 46 | Q18 | no | Keep the three invalidation clocks separate | root/guide.rs:57 root/menu.rs:236 root/settings_screen.rs:117 |
| 98 | 3 · player | player · Resolve the current window player | 3 / 2 / 3 | 23 | Q2 | no | Capture existing Player handles at composition only. Preserve absent and retired windows | root/live_tune/selection.rs:148 root/vod.rs:38,59 |
| 108 | 3 · live_tune | tune_registered · Start an identified live tune | 2 / 1 / 2 | 81 | Q4 | no | Use narrow callbacks preserving scope, registration and focus semantics | root/sports_watch.rs:953,1130 |
| 109 | 3 · sports_watch | details_event · Project Sports watch state and routes | 2 / 2 / 2 | 81 | W37 | no | Separate selected-event presentation from hub navigation | root/play_bar.rs:449 root/sports.rs:901 |
| 110 | 3 · sports_watch | playing · Project Sports watch state and routes | 2 / 2 / 2 | 81 | W37 | no | Separate selected-event presentation from hub navigation | root/play_bar.rs:319 root/sports.rs:885 |
| 113 | 3 · sports | verified_live_listing · Coordinate Sports navigation and discovery | 2 / 2 / 2 | 74 | W37 | no | Separate event routes, preview restoration and read projections | root/panels.rs:48 root/sports_watch.rs:1739 |
| 115 | 3 · play_bar | open_live_games · Open the live-games strip | 2 / 2 / 2 | 71 | W37 | yes | Inject its existing route into the menu | root/menu.rs:43 root/sports_watch.rs:1624 |
| 116 | 3 · guide | store · Obtain guide state for another coordinator | 2 / 2 / 2 | 71 | Q17 | no | Replace store access with the specific projection at each consumer | root/live_tune.rs:384 root/menu.rs:92 |
| 117 | 3 · play_bar | captures · Determine whether playback controls own input | 2 / 2 / 2 | 69 | W47 | yes | Expose a named PlayBar input or visibility decision to hooks | root/panels.rs:121 root/sports_watch.rs:1491 |
| 118 | 3 · sports_watch | on_screen · Project Sports watch state and routes | 2 / 2 / 2 | 69 | W37 | no | Separate selected-event presentation from hub navigation | root/panels.rs:164 root/play_bar.rs:178 |
| 119 | 3 · sports_watch | replay_labels · Project Sports watch state and routes | 2 / 2 / 2 | 69 | W37 | no | Separate selected-event presentation from hub navigation | root/panels.rs:173 root/play_bar.rs:179 |
| 120 | 3 · multiview | is_open · Resolve active tile and PIN state | 2 / 2 / 2 | 68 | Q2 | no | Keep separate tile state and admission predicates on the multiview owner | root/cast.rs:187 root/sports_watch.rs:1254 |
| 121 | 3 · settings_screen | is_open · Coordinate Settings lifetime | 2 / 2 / 2 | 67 | Q10 | no | Bind Settings routes at composition. Retain separate screen lifetime checks | root/organization.rs:249 root/sports.rs:895 |
| 122 | 3 · sports_tune | fullscreen · Coordinate Sports admission and view transitions | 2 / 2 / 2 | 65 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/sports.rs:741 root/sports_watch.rs:446 |
| 123 | 3 · guide | facts · Obtain guide state for another coordinator | 2 / 2 / 2 | 63 | Q17 | no | Replace store access with the specific projection at each consumer | root/menu.rs:86 root/sports.rs:878 |
| 124 | 3 · sports_watch | cancel_pending · Handle Sports candidate lifecycle | 2 / 1 / 2 | 61 | Q4 | no | Preserve reject and commit ordering at the existing owner | root/sports.rs:159,782 |
| 125 | 3 · sports_watch | is_confirmed · Project Sports watch state and routes | 2 / 1 / 3 | 61 | W37 | no | Separate selected-event presentation from hub navigation | root/sports.rs:634,661,1371 |
| 126 | 3 · sports_watch | watch · Admit a specific sports listing | 2 / 1 / 2 | 61 | Q4 | no | Inject the scoped listing action with its original identity | root/sports.rs:448,1409 |
| 127 | 3 · player | can_return · Project player layout or transport affordances | 2 / 2 / 2 | 61 | Q2 | no | Pass the specific capability into each consumer, preserving player lifetime | root/guide.rs:39 root/sports.rs:739 |
| 128 | 3 · player_windows | on_surface, on_surface_untracked · Resolve secondary window ownership | 2 / 2 / 4 | 60 | Q2 | yes | Bind the surface and audio ownership projection to the window hooks | root/live_tune.rs:1016 root/player.rs:49,54,60 |
| 129 | 3 · live_tune | tune_scoped · Start an identified live tune | 2 / 2 / 2 | 60 | Q4 | no | Use narrow callbacks preserving scope, registration and focus semantics | root/multiview.rs:367 root/search.rs:121 |
| 133 | 3 · live_tune | LiveTuneEpoch::has_deferred_reauthorization · Manage deferred reauthorization on handoff | 2 / 1 / 2 | 54 | Q9 | yes | Combine defer and resume bookkeeping in the live-tune owner without dropping the resume check | root/sports_tune.rs:333,625 |
| 134 | 3 · live_tune | LiveTuneEpoch::resume_deferred · Manage deferred reauthorization on handoff | 2 / 1 / 2 | 54 | Q9 | yes | Combine defer and resume bookkeeping in the live-tune owner without dropping the resume check | root/sports_tune.rs:309,462 |
| 135 | 3 · sports_tune | supersede · Retire a pending Sports tune | 2 / 1 / 2 | 54 | Q4 | yes | Provide an owner command that preserves the cancellation reason | root/live_tune.rs:135,473 |
| 136 | 3 · panels | touch_zap_touched · Handle touch channel switching | 2 / 2 / 2 | 53 | W47 | yes | Bind the touch-zap operations when the gesture handler is constructed | root/chooser.rs:53 root/play_bar.rs:84 |
| 138 | 3 · search | open · Manage search navigation and return | 2 / 2 / 2 | 51 | Q17 | no | Retain explicit Sports return identity and refresh checks | root/menu.rs:154 root/play_bar.rs:719 |
| 139 | 3 · media | volume_level · Resolve effective audio level | 2 / 2 / 2 | 45 | Q2 | yes | Inject the media owner projection, preserving local and remote distinctions | root/play_bar.rs:122 root/player.rs:51 |
| 140 | 3 · sports_tune | select · Coordinate Sports admission and view transitions | 2 / 1 / 2 | 45 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/sports_watch.rs:935,1874 |
| 141 | 3 · shared | library_catalog_shown, library_catalog_shown_untracked · Identify the active library screen | 2 / 1 / 2 | 44 | Q17 | yes | Bind a named library visibility question, preserving action-time reads | root/sports.rs:67,574 |
| 142 | 3 · cast | paused · Read receiver transport state | 2 / 1 / 2 | 44 | Q2 | no | Inject owner-derived effective pause or volume where consumed | root/play_bar.rs:97,342 |
| 143 | 3 · cast | picker_open · Offer and control AirPlay presentation | 2 / 1 / 2 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:98,513 |
| 144 | 3 · player | layout_rect · Project player layout or transport affordances | 2 / 2 / 2 | 43 | Q2 | no | Pass the specific capability into each consumer, preserving player lifetime | root/guide.rs:37 root/panels.rs:120 |
| 147 | 3 · live_tune | reuse_guide · Coordinate pending or previous playback | 2 / 1 / 2 | 41 | Q4 | no | Keep replay and pending selection identities separate. Pass only the relevant operation | root/sports_watch.rs:1041,1122 |
| 148 | 3 · live_tune | starting · Coordinate pending or previous playback | 2 / 1 / 2 | 41 | Q4 | no | Keep replay and pending selection identities separate. Pass only the relevant operation | root/sports_watch.rs:690,753 |
| 149 | 3 · shared | list_version · Observe individual owner revisions | 2 / 2 / 2 | 41 | Q18 | no | Keep the three invalidation clocks separate | root/multiview.rs:505 root/play_bar.rs:171 |
| 151 | 3 · menu | open_group_options · Offer group options for the current selection | 2 / 2 / 2 | 37 | W41 | yes | Bind the existing group action and availability hook to Guide and channel list | root/channels_list.rs:184 root/guide.rs:34 |
| 152 | 3 · chrome | back_controls · Determine Back and exit handling | 2 / 2 / 2 | 36 | W47 | yes | Inject a Chrome-owned Back decision preserving the deadline | root/play_bar.rs:46 root/updates.rs:65 |
| 154 | 3 · parental | request_if · Resume the still-current protected request | 2 / 2 / 2 | 35 | Q9 | yes | Inject conditional admission, preserving the continuation predicate | root/recordings.rs:203 root/settings_screen.rs:30 |
| 156 | 3 · guide | list_entry, list_entry_untracked · Resolve the selected guide list or entry | 2 / 2 / 2 | 34 | Q17 | no | Prefer an identity-bound guide selection operation, preserving fresh snapshots | root/channels_list.rs:88 root/multiview.rs:534 |
| 157 | 3 · media | is_local_muted · Resolve effective audio level | 2 / 2 / 2 | 32 | Q2 | yes | Inject the media owner projection, preserving local and remote distinctions | root/multiview.rs:27 root/player.rs:56 |
| 160 | 3 · guide | list_channel · Resolve the selected guide list or entry | 2 / 1 / 2 | 25 | Q17 | no | Prefer an identity-bound guide selection operation, preserving fresh snapshots | root/channels_list.rs:23,130 |
| 161 | 3 · player_windows | audible · Resolve secondary window ownership | 2 / 2 / 2 | 22 | Q2 | yes | Bind the surface and audio ownership projection to the window hooks | root/media.rs:25 root/multiview.rs:25 |
| 163 | 3 · pip | in_window · Determine PiP presentation and availability | 2 / 1 / 2 | 19 | Q2 | no | Use the PiP owner for offers and retain the separate native window observation | root/cast.rs:172,188 |
| 173 | 3 · channels_list | is_open_untracked · Enter or leave the channel list | 2 / 2 / 2 | 62 | - | yes | Inject list visibility and navigation hooks | root/panels.rs:269 root/sports_watch.rs:304 |
| 184 | 3 · menu | close_description · Control description ownership | 2 / 2 / 2 | 45 | - | yes | Inject description commands and a visibility projection into the relevant opener | root/panels.rs:323 root/recordings.rs:250 |
| 188 | 3 · media | delay_ms · Present media timing state | 2 / 2 / 2 | 37 | - | no | Keep delay and sleep countdown as independent projections | root/panels.rs:112 root/player.rs:62 |
| 223 | 3 · sports | open_game_panel · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 63 | W37 | no | Separate event routes, preview restoration and read projections | root/play_bar.rs:450 |
| 224 | 3 · sports | open · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 61 | W37 | no | Separate event routes, preview restoration and read projections | root/sports_watch.rs:1887 |
| 225 | 3 · sports | restore_preview · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 61 | W37 | no | Separate event routes, preview restoration and read projections | root/sports_watch.rs:1886 |
| 226 | 3 · sports_watch | provide · Project Sports watch state and routes | 1 / 1 / 1 | 61 | W37 | no | Separate selected-event presentation from hub navigation | root/sports.rs:770 |
| 227 | 3 · sports_watch | returns_to_hub · Project Sports watch state and routes | 1 / 1 / 1 | 61 | W37 | no | Separate selected-event presentation from hub navigation | root/sports.rs:152 |
| 228 | 3 · sports_watch | unconfirm · Handle Sports candidate lifecycle | 1 / 1 / 1 | 61 | Q4 | no | Preserve reject and commit ordering at the existing owner | root/sports.rs:609 |
| 229 | 3 · sports_watch | watch_club_listing · Admit a specific sports listing | 1 / 1 / 1 | 61 | Q4 | no | Inject the scoped listing action with its original identity | root/sports.rs:703 |
| 230 | 3 · sports_watch | watch_possible · Admit a specific sports listing | 1 / 1 / 1 | 61 | Q4 | no | Inject the scoped listing action with its original identity | root/sports.rs:1426 |
| 231 | 3 · play_bar | hide · Update play bar interaction state | 1 / 1 / 1 | 60 | W47 | yes | Inject the play bar interaction command into view builders | root/sports_watch.rs:444 |
| 232 | 3 · sports_watch | live_games · Project Sports watch state and routes | 1 / 1 / 1 | 60 | W37 | no | Separate selected-event presentation from hub navigation | root/play_bar.rs:177 |
| 233 | 3 · sports_watch | open_hub · Project Sports watch state and routes | 1 / 1 / 1 | 60 | W37 | no | Separate selected-event presentation from hub navigation | root/play_bar.rs:183 |
| 234 | 3 · sports_watch | pick · Project Sports watch state and routes | 1 / 1 / 1 | 60 | W37 | no | Separate selected-event presentation from hub navigation | root/play_bar.rs:187 |
| 236 | 3 · settings_screen | open_sports · Coordinate Settings lifetime | 1 / 1 / 1 | 59 | Q10 | no | Bind Settings routes at composition. Retain separate screen lifetime checks | root/sports.rs:583 |
| 237 | 3 · sports | mappings_changed · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 59 | W37 | no | Separate event routes, preview restoration and read projections | root/settings_screen.rs:28 |
| 238 | 3 · live_tune | cast_return · Transfer transport control between local and cast | 1 / 1 / 1 | 58 | Q3 | yes | Inject a transport command at the cast hook builder | root/cast.rs:223 |
| 239 | 3 · live_tune | cast_set_paused · Transfer transport control between local and cast | 1 / 1 / 1 | 58 | Q3 | yes | Inject a transport command at the cast hook builder | root/cast.rs:217 |
| 240 | 3 · live_tune | cast_stop_local · Transfer transport control between local and cast | 1 / 1 / 1 | 58 | Q3 | yes | Inject a transport command at the cast hook builder | root/cast.rs:202 |
| 244 | 3 · cast | change · Offer and run a transfer to an eligible destination | 1 / 1 / 1 | 58 | Q3 | no | Keep availability separate from admission. Bind receiver commands at chooser creation | root/live_tune.rs:670 |
| 245 | 3 · live_tune | watch_focused · Start an identified live tune | 1 / 1 / 1 | 58 | Q4 | no | Use narrow callbacks preserving scope, registration and focus semantics | root/guide.rs:111 |
| 246 | 3 · multiview | awaiting_pin · Resolve active tile and PIN state | 1 / 1 / 1 | 57 | Q2 | no | Keep separate tile state and admission predicates on the multiview owner | root/live_tune.rs:1027 |
| 247 | 3 · multiview | restore_tile · Subscribe to tile changes or restore a tile | 1 / 1 / 1 | 57 | Q4 | no | Preserve subscription lifetime and rollback separately | root/live_tune.rs:1040 |
| 248 | 3 · menu | close_sports · Control the Sports menu | 1 / 1 / 1 | 56 | W37 | yes | Inject the Sports menu route at assembly | root/sports.rs:737 |
| 249 | 3 · sports_watch | protects_history_listing · Protect scores in playback and history labels | 1 / 1 / 1 | 56 | W37 | yes | Inject the existing score-visibility decisions where labels are constructed. Keep history and playback scopes distinct | root/chooser.rs:57 |
| 253 | 3 · recordings | record_sports · Request a recording from a selected origin | 1 / 1 / 1 | 55 | Q7 | no | Retain the one request builder. Bind existing entry actions, preserving original airtime | root/sports.rs:508 |
| 254 | 3 · recordings | sports_recordable · Present recording affordances | 1 / 1 / 1 | 55 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/sports.rs:504 |
| 255 | 3 · sports | visible · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 55 | W37 | no | Separate event routes, preview restoration and read projections | root/recordings.rs:120 |
| 256 | 3 · live_tune | LiveTuneEpoch::cancel_selection · Retire a Sports selection safely | 1 / 1 / 1 | 54 | Q4 | yes | Delegate cancellation and retirement to an epoch-bound command | root/sports_tune.rs:457 |
| 257 | 3 · live_tune | LiveTuneEpoch::retire · Retire a Sports selection safely | 1 / 1 / 1 | 54 | Q4 | yes | Delegate cancellation and retirement to an epoch-bound command | root/sports_tune.rs:307 |
| 258 | 3 · live_tune | LiveTuneEpoch::waiting_for_admission · Check if admission is still pending | 1 / 1 / 1 | 54 | Q9 | yes | Ask the pending request for its admission state | root/sports_tune.rs:191 |
| 261 | 3 · live_tune | LiveTuneEpoch::auxiliary · Admit or reuse a selected tune | 1 / 1 / 1 | 54 | Q4 | no | Preserve distinct main, auxiliary and reuse semantics in an owner operation | root/sports_tune.rs:620 |
| 262 | 3 · live_tune | LiveTuneEpoch::begin · Admit or reuse a selected tune | 1 / 1 / 1 | 54 | Q4 | no | Preserve distinct main, auxiliary and reuse semantics in an owner operation | root/sports_tune.rs:618 |
| 263 | 3 · live_tune | LiveTuneEpoch::reopen · Admit or reuse a selected tune | 1 / 1 / 1 | 54 | Q4 | no | Preserve distinct main, auxiliary and reuse semantics in an owner operation | root/sports_tune.rs:611 |
| 264 | 3 · live_tune | LiveTuneEpoch::reuse_selection · Admit or reuse a selected tune | 1 / 1 / 1 | 54 | Q4 | no | Preserve distinct main, auxiliary and reuse semantics in an owner operation | root/sports_tune.rs:774 |
| 265 | 3 · sports_tune | provide · Coordinate Sports admission and view transitions | 1 / 1 / 1 | 54 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/live_tune.rs:98 |
| 266 | 3 · panels | channel_number_active · Check panel input availability | 1 / 1 / 1 | 53 | W47 | yes | Delegate the input decision to the panels owner | root/sports_watch.rs:1262 |
| 267 | 3 · search | is_open · Determine active search input | 1 / 1 / 1 | 53 | Q17 | yes | Supply the search owner focus decision | root/sports.rs:929 |
| 268 | 3 · search | picking · Determine active search input | 1 / 1 / 1 | 53 | Q17 | yes | Supply the search owner focus decision | root/sports.rs:939 |

</details>

<details>
<summary>Other lateral targets · 272–519</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 272 | 3 · search | close · Manage search navigation and return | 1 / 1 / 3 | 53 | Q17 | no | Retain explicit Sports return identity and refresh checks | root/sports.rs:577,586,596 |
| 273 | 3 · search | open_sports · Manage search navigation and return | 1 / 1 / 1 | 53 | Q17 | no | Retain explicit Sports return identity and refresh checks | root/sports.rs:572 |
| 274 | 3 · search | refresh_sports · Manage search navigation and return | 1 / 1 / 1 | 53 | Q17 | no | Retain explicit Sports return identity and refresh checks | root/sports.rs:392 |
| 275 | 3 · search | return_from_sports · Manage search navigation and return | 1 / 1 / 1 | 53 | Q17 | no | Retain explicit Sports return identity and refresh checks | root/sports.rs:575 |
| 276 | 3 · sports | open_event · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 53 | W37 | no | Separate event routes, preview restoration and read projections | root/search.rs:146 |
| 277 | 3 · sports | search_matches · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 53 | W37 | no | Separate event routes, preview restoration and read projections | root/search.rs:145 |
| 278 | 3 · sports | search_offered · Coordinate Sports navigation and discovery | 1 / 1 / 1 | 53 | W37 | no | Separate event routes, preview restoration and read projections | root/search.rs:144 |
| 279 | 3 · sports_watch | live_game_playing_or_starting · Project Sports watch state and routes | 1 / 1 / 1 | 53 | W37 | no | Separate selected-event presentation from hub navigation | root/panels.rs:270 |
| 280 | 3 · sports_watch | stop_rejected_candidate · Handle Sports candidate lifecycle | 1 / 1 / 1 | 53 | Q4 | no | Preserve reject and commit ordering at the existing owner | root/menu.rs:41 |
| 281 | 3 · sports_watch | unverified_badge · Project Sports watch state and routes | 1 / 1 / 1 | 53 | W37 | no | Separate selected-event presentation from hub navigation | root/panels.rs:51 |
| 287 | 3 · player_windows | awaiting_pin · Coordinate player window admission and recovery | 1 / 1 / 1 | 50 | Q4 | no | Keep pending PIN, subscriptions and rollback separate | root/live_tune.rs:1023 |
| 288 | 3 · player_windows | take_rollback · Coordinate player window admission and recovery | 1 / 1 / 1 | 50 | Q4 | no | Keep pending PIN, subscriptions and rollback separate | root/live_tune.rs:1035 |
| 289 | 3 · sports_tune | can_add_to_multiview · Offer and request a tile | 1 / 1 / 1 | 49 | Q2 | yes | Bind the tile request with a separate owner eligibility query | root/sports.rs:484 |
| 290 | 3 · sports_tune | select_multiview · Offer and request a tile | 1 / 1 / 1 | 49 | Q2 | yes | Bind the tile request with a separate owner eligibility query | root/sports.rs:492 |
| 292 | 3 · sports_tune | playing_action · Coordinate Sports admission and view transitions | 1 / 1 / 1 | 49 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/sports.rs:477 |
| 303 | 3 · sports_tune | now · Coordinate Sports admission and view transitions | 1 / 1 / 1 | 45 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/sports_watch.rs:504 |
| 304 | 3 · sports_watch | admitted · Handle Sports candidate lifecycle | 1 / 1 / 1 | 45 | Q4 | no | Preserve reject and commit ordering at the existing owner | root/sports_tune.rs:1110 |
| 305 | 3 · panels | enabled · Check panel input availability | 1 / 1 / 1 | 44 | W47 | yes | Delegate the input decision to the panels owner | root/play_bar.rs:315 |
| 306 | 3 · panels | touch_zap_live · Handle touch channel switching | 1 / 1 / 1 | 44 | W47 | yes | Bind the touch-zap operations when the gesture handler is constructed | root/play_bar.rs:308 |
| 307 | 3 · panels | touch_zap_zap · Handle touch channel switching | 1 / 1 / 2 | 44 | W47 | yes | Bind the touch-zap operations when the gesture handler is constructed | root/play_bar.rs:661,666 |
| 308 | 3 · play_bar | used · Update play bar interaction state | 1 / 1 / 1 | 44 | W47 | yes | Inject the play bar interaction command into view builders | root/panels.rs:327 |
| 309 | 3 · cast | airplay_beside_cast · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:100 |
| 310 | 3 · cast | airplay_in_use · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:102 |
| 311 | 3 · cast | airplay_offered · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:333 |
| 312 | 3 · cast | airplay_overlay · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:91 |
| 313 | 3 · cast | available · Offer and run a transfer to an eligible destination | 1 / 1 / 1 | 44 | Q3 | no | Keep availability separate from admission. Bind receiver commands at chooser creation | root/play_bar.rs:330 |
| 314 | 3 · cast | bump_airplay_menu · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:708 |
| 315 | 3 · cast | open · Offer and run a transfer to an eligible destination | 1 / 1 / 1 | 44 | Q3 | no | Keep availability separate from admission. Bind receiver commands at chooser creation | root/play_bar.rs:700 |
| 316 | 3 · cast | paused_intent · Read receiver transport state | 1 / 1 / 1 | 44 | Q2 | no | Inject owner-derived effective pause or volume where consumed | root/play_bar.rs:95 |
| 317 | 3 · cast | select_airplay · Offer and control AirPlay presentation | 1 / 1 / 1 | 44 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/play_bar.rs:706 |
| 318 | 3 · cast | supports · Offer and run a transfer to an eligible destination | 1 / 1 / 3 | 44 | Q3 | no | Keep availability separate from admission. Bind receiver commands at chooser creation | root/play_bar.rs:340,348,350 |
| 319 | 3 · play_bar | tapped · Update play bar interaction state | 1 / 1 / 1 | 43 | W47 | yes | Inject the play bar interaction command into view builders | root/recordings.rs:246 |
| 320 | 3 · recordings | toggle_current · Request a recording from a selected origin | 1 / 1 / 1 | 43 | Q7 | no | Retain the one request builder. Bind existing entry actions, preserving original airtime | root/play_bar.rs:680 |
| 337 | 3 · live_tune | cancel · Coordinate pending or previous playback | 1 / 1 / 1 | 41 | Q4 | no | Keep replay and pending selection identities separate. Pass only the relevant operation | root/sports_watch.rs:487 |
| 338 | 3 · live_tune | previous_key · Coordinate pending or previous playback | 1 / 1 / 1 | 41 | Q4 | no | Keep replay and pending selection identities separate. Pass only the relevant operation | root/sports_watch.rs:592 |
| 339 | 3 · live_tune | ready_replay_key · Coordinate pending or previous playback | 1 / 1 / 1 | 41 | Q4 | no | Keep replay and pending selection identities separate. Pass only the relevant operation | root/sports_watch.rs:526 |
| 340 | 3 · sports_watch | on_outcome · Handle Sports candidate lifecycle | 1 / 1 / 1 | 41 | Q4 | no | Preserve reject and commit ordering at the existing owner | root/live_tune/selection.rs:20 |
| 341 | 3 · sports_watch | previous · Project Sports watch state and routes | 1 / 1 / 1 | 41 | W37 | no | Separate selected-event presentation from hub navigation | root/live_tune/selection.rs:157 |
| 342 | 3 · play_bar | hover · Update play bar interaction state | 1 / 1 / 1 | 40 | W47 | yes | Inject the play bar interaction command into view builders | root/multiview.rs:54 |
| 367 | 3 · settings_screen | open · Coordinate Settings lifetime | 1 / 1 / 1 | 37 | Q10 | no | Bind Settings routes at composition. Retain separate screen lifetime checks | root/menu.rs:146 |
| 381 | 3 · cast | show_airplay_setup · Offer and control AirPlay presentation | 1 / 1 / 1 | 36 | Q3 | no | Separate picker wiring from transfer commands before injecting a view factory | root/settings_screen.rs:69 |
| 385 | 3 · recordings | is_busy_or_starting · Check recording state for controls | 1 / 1 / 1 | 35 | Q8 | yes | Pass a recording status decision to play bar and panel hooks | root/panels.rs:225 |
| 386 | 3 · vod | returns_to · Resolve the destination after VOD | 1 / 1 / 1 | 35 | Q17 | yes | Bind the VOD return decision and preserve the original screen | root/play_bar.rs:65 |
| 395 | 3 · recordings | available · Present recording affordances | 1 / 1 / 1 | 35 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/panels.rs:229 |
| 400 | 3 · media | audible_volume · Resolve effective audio level | 1 / 1 / 1 | 34 | Q2 | yes | Inject the media owner projection, preserving local and remote distinctions | root/play_bar.rs:123 |
| 401 | 3 · media | is_muted · Resolve effective audio level | 1 / 1 / 1 | 34 | Q2 | yes | Inject the media owner projection, preserving local and remote distinctions | root/play_bar.rs:121 |
| 402 | 3 · media | set_volume · Route volume and mute commands | 1 / 1 / 1 | 34 | Q2 | yes | Provide media commands to the panel hooks | root/play_bar.rs:124 |
| 403 | 3 · media | toggle_mute · Route volume and mute commands | 1 / 1 / 1 | 34 | Q2 | yes | Provide media commands to the panel hooks | root/play_bar.rs:649 |
| 409 | 3 · player | seek_target · Project player layout or transport affordances | 1 / 1 / 1 | 34 | Q2 | no | Pass the specific capability into each consumer, preserving player lifetime | root/panels.rs:119 |
| 414 | 3 · multiview | subscribe · Subscribe to tile changes or restore a tile | 1 / 1 / 1 | 33 | Q4 | no | Preserve subscription lifetime and rollback separately | root/menu.rs:241 |
| 417 | 3 · search | clear_history · Clear stored search history | 1 / 1 / 1 | 32 | Q19 | yes | Inject a history clear command preserving invalidation | root/settings_screen.rs:68 |
| 421 | 3 · chooser | close_if_cast_or_airplay · Dismiss the owning chooser | 1 / 1 / 1 | 31 | Q3 | yes | Inject a scoped dismissal callback, preserving the picker-kind check | root/cast.rs:240 |
| 422 | 3 · chooser | open · Open a chooser at the intended destination | 1 / 1 / 1 | 31 | Q3 | yes | Inject the chooser route at window assembly | root/cast.rs:237 |
| 423 | 3 · chooser | show_receivers · Open a chooser at the intended destination | 1 / 1 / 1 | 31 | Q3 | yes | Inject the chooser route at window assembly | root/cast.rs:234 |
| 424 | 3 · menu | has_group_options · Offer group options for the current selection | 1 / 1 / 1 | 31 | W41 | yes | Bind the existing group action and availability hook to Guide and channel list | root/channels_list.rs:181 |
| 428 | 3 · cast | destination_selected · Offer and run a transfer to an eligible destination | 1 / 1 / 1 | 31 | Q3 | no | Keep availability separate from admission. Bind receiver commands at chooser creation | root/chooser.rs:38 |
| 430 | 3 · recordings | channel_menu_action · Present recording affordances | 1 / 1 / 1 | 30 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/menu.rs:111 |
| 431 | 3 · recordings | details_can_record · Present recording affordances | 1 / 1 / 1 | 30 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/menu.rs:114 |
| 432 | 3 · recordings | perform_channel_action · Request a recording from a selected origin | 1 / 1 / 1 | 30 | Q7 | no | Retain the one request builder. Bind existing entry actions, preserving original airtime | root/menu.rs:130 |
| 433 | 3 · recordings | record_details · Request a recording from a selected origin | 1 / 1 / 1 | 30 | Q7 | no | Retain the one request builder. Bind existing entry actions, preserving original airtime | root/menu.rs:126 |
| 434 | 3 · recordings | record_origin · Request a recording from a selected origin | 1 / 1 / 1 | 30 | Q7 | no | Retain the one request builder. Bind existing entry actions, preserving original airtime | root/menu.rs:122 |
| 435 | 3 · recordings | subscribe · Present recording affordances | 1 / 1 / 1 | 30 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/menu.rs:242 |
| 436 | 3 · settings_screen | close · Coordinate Settings lifetime | 1 / 1 / 1 | 30 | Q10 | no | Bind Settings routes at composition. Retain separate screen lifetime checks | root/organization.rs:250 |
| 438 | 3 · menu | empty_group_settings_available · Offer group options for the current selection | 1 / 1 / 1 | 29 | W41 | yes | Bind the existing group action and availability hook to Guide and channel list | root/guide.rs:157 |
| 439 | 3 · menu | open_empty_group_settings · Offer group options for the current selection | 1 / 1 / 1 | 29 | W41 | yes | Bind the existing group action and availability hook to Guide and channel list | root/guide.rs:160 |
| 451 | 3 · multiview | tile_on · Resolve active tile and PIN state | 1 / 1 / 1 | 29 | Q2 | no | Keep separate tile state and admission predicates on the multiview owner | root/sports_tune.rs:60 |
| 452 | 3 · channels_list | preview_rect · Place the channel preview | 1 / 1 / 1 | 28 | Q2 | yes | Inject the existing preview projection | root/player.rs:213 |
| 462 | 3 · recordings | badge · Present recording affordances | 1 / 1 / 1 | 27 | Q7 | no | Use owner projections for each offer, retaining the separate update subscription | root/guide.rs:107 |
| 463 | 3 · organization | open_context_reorder · Start reordering an identified selection | 1 / 1 / 1 | 26 | Q10 | yes | Bind the selected reorder command at menu creation | root/menu.rs:183 |
| 464 | 3 · organization | open_group_reorder · Start reordering an identified selection | 1 / 1 / 1 | 26 | Q10 | yes | Bind the selected reorder command at menu creation | root/menu.rs:198 |
| 465 | 3 · organization | open_playlist_reorder · Start reordering an identified selection | 1 / 1 / 1 | 26 | Q10 | yes | Bind the selected reorder command at menu creation | root/menu.rs:218 |
| 470 | 3 · guide | preview_rect · Lay out guide chrome and preview | 1 / 1 / 1 | 26 | Q2 | no | Pass only layout projections required by each view | root/player.rs:216 |
| 471 | 3 · organization | open · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:200 |
| 472 | 3 · organization | open_mode · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:190 |
| 473 | 3 · organization | open_sort · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:192 |
| 474 | 3 · organization | rename_channel · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:215 |
| 475 | 3 · organization | rename_group · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:212 |
| 476 | 3 · organization | set_block · Route organization editor operations | 1 / 1 / 1 | 26 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/menu.rs:181 |
| 477 | 3 · player | backdrop_clear · Project player layout or transport affordances | 1 / 1 / 1 | 26 | Q2 | no | Pass the specific capability into each consumer, preserving player lifetime | root/guide.rs:36 |
| 482 | 3 · backup | export · Export a backup under the required grant | 1 / 1 / 1 | 25 | W09 | yes | Inject one gated export command at Settings construction | root/settings_screen.rs:52 |
| 483 | 3 · backup | pickers · Choose an available backup destination | 1 / 1 / 1 | 25 | W09 | yes | Inject the picker availability and refresh hook | root/settings_screen.rs:65 |
| 484 | 3 · backup | probe_pickers · Choose an available backup destination | 1 / 1 / 1 | 25 | W09 | yes | Inject the picker availability and refresh hook | root/settings_screen.rs:51 |
| 485 | 3 · backup | request_restore · Restore from the selected backup | 1 / 1 / 1 | 25 | Q18 | yes | Inject the restore request with its existing confirmation | root/settings_screen.rs:53 |
| 487 | 3 · guide | list_len · Resolve the selected guide list or entry | 1 / 1 / 1 | 25 | Q17 | no | Prefer an identity-bound guide selection operation, preserving fresh snapshots | root/channels_list.rs:74 |
| 501 | 3 · pip | disabled_reason · Determine PiP presentation and availability | 1 / 1 / 1 | 24 | Q2 | no | Use the PiP owner for offers and retain the separate native window observation | root/panels.rs:63 |
| 502 | 3 · pip | offered_in_strip · Determine PiP presentation and availability | 1 / 1 / 1 | 24 | Q2 | no | Use the PiP owner for offers and retain the separate native window observation | root/panels.rs:203 |
| 503 | 3 · pip | supported · Determine PiP presentation and availability | 1 / 1 / 1 | 24 | Q2 | no | Use the PiP owner for offers and retain the separate native window observation | root/settings_screen.rs:113 |
| 504 | 3 · remote_editor | open · Open remote customization | 1 / 1 / 1 | 23 | W47 | yes | Bind the editor route to Settings | root/settings_screen.rs:67 |
| 505 | 3 · updates | open · Open update settings | 1 / 1 / 1 | 23 | W13 | yes | Inject the update route | root/settings_screen.rs:66 |
| 507 | 3 · organization | guide_order · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:125 |
| 508 | 3 · organization | guide_order_focus · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:126 |
| 509 | 3 · organization | guide_order_keys · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:120 |
| 510 | 3 · organization | guide_order_open · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:83 |
| 511 | 3 · organization | guide_order_scope · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:118 |
| 512 | 3 · organization | inline_order_open · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:82 |
| 513 | 3 · organization | invalidate_changed_guide_order · Track the active guide reorder session | 1 / 1 / 1 | 22 | Q10 | yes | Pass the reorder session projection to Guide and retain invalidation on change | root/guide.rs:123 |
| 516 | 3 · cast | volume · Read receiver transport state | 1 / 1 / 1 | 22 | Q2 | no | Inject owner-derived effective pause or volume where consumed | root/media.rs:23 |
| 517 | 3 · guide | groups_width · Lay out guide chrome and preview | 1 / 1 / 1 | 22 | Q2 | no | Pass only layout projections required by each view | root/organization.rs:180 |
| 518 | 3 · guide | header_now · Lay out guide chrome and preview | 1 / 1 / 1 | 22 | Q2 | no | Pass only layout projections required by each view | root/organization.rs:178 |
| 519 | 3 · guide | rail_width · Lay out guide chrome and preview | 1 / 1 / 1 | 22 | Q2 | no | Pass only layout projections required by each view | root/organization.rs:179 |

</details>

<details>
<summary>Other lateral targets · 520–752</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 520 | 3 · organization | draft_playlist · Route organization editor operations | 1 / 1 / 1 | 22 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/guide.rs:116 |
| 521 | 3 · organization | drag_callbacks · Route organization editor operations | 1 / 1 / 1 | 22 | Q10 | no | Separate editor lifetime from selection-specific mutation commands | root/guide.rs:117 |
| 522 | 3 · player_windows | subscribe · Coordinate player window admission and recovery | 1 / 1 / 1 | 22 | Q4 | no | Keep pending PIN, subscriptions and rollback separate | root/menu.rs:240 |
| 541 | 3 · shared | guide_pages · Resolve current guide content | 1 / 1 / 1 | 16 | Q18 | no | Provide feature-specific read projections, not a shared application context | root/guide.rs:55 |
| 542 | 3 · shared | favorites · Read current favorite membership | 1 / 1 / 1 | 15 | Q19 | yes | Bind membership queries where views are built. Avoid exposing mutable state | root/search.rs:100 |
| 547 | 3 · sports_tune | abandon · Retire a pending Sports tune | 1 / 1 / 1 | 14 | Q4 | yes | Provide an owner command that preserves the cancellation reason | root/live_tune/selection.rs:122 |
| 549 | 3 · sports_tune | staged_on_main · Coordinate Sports admission and view transitions | 1 / 1 / 1 | 14 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/live_tune/selection.rs:93 |
| 550 | 3 · sports_tune | wake_deferred_tile_prompts · Coordinate Sports admission and view transitions | 1 / 1 / 1 | 14 | Q4 | no | Keep presentation, tile ownership and admission distinct | root/live_tune/selection.rs:22 |
| 552 | 3 · chrome | exit_deadline · Determine Back and exit handling | 1 / 1 / 1 | 12 | W47 | yes | Inject a Chrome-owned Back decision preserving the deadline | root/rate_match.rs:139 |
| 560 | 3 · player_windows | command · Coordinate player window admission and recovery | 1 / 1 / 1 | 10 | Q4 | no | Keep pending PIN, subscriptions and rollback separate | root/media.rs:29 |
| 622 | 3 · panels | snapshot_untracked · Read current panel visibility | 1 / 1 / 1 | 44 | - | yes | Bind a panel visibility accessor and preserve tracking at the caller | root/play_bar.rs:243 |
| 623 | 3 · menu | close · Route contextual menu requests | 1 / 1 / 1 | 44 | - | no | Inject each context route where constructed, preserving selection identity | root/play_bar.rs:634 |
| 633 | 3 · channels_list | open · Enter or leave the channel list | 1 / 1 / 1 | 41 | - | yes | Inject list visibility and navigation hooks | root/play_bar.rs:693 |
| 641 | 3 · menu | open_playlist_options · Route contextual menu requests | 1 / 1 / 1 | 37 | - | no | Inject each context route where constructed, preserving selection identity | root/settings_screen.rs:78 |
| 665 | 3 · menu | open_channel · Route contextual menu requests | 1 / 1 / 1 | 31 | - | no | Inject each context route where constructed, preserving selection identity | root/channels_list.rs:189 |
| 672 | 3 · menu | is_sports_program_details · Control description ownership | 1 / 1 / 1 | 30 | - | yes | Inject description commands and a visibility projection into the relevant opener | root/recordings.rs:86 |
| 677 | 3 · menu | open · Route contextual menu requests | 1 / 1 / 1 | 29 | - | no | Inject each context route where constructed, preserving selection identity | root/guide.rs:84 |
| 678 | 3 · menu | open_at · Route contextual menu requests | 1 / 1 / 1 | 29 | - | no | Inject each context route where constructed, preserving selection identity | root/guide.rs:115 |
| 679 | 3 · menu | open_timeline_context · Route contextual menu requests | 1 / 1 / 1 | 29 | - | no | Inject each context route where constructed, preserving selection identity | root/guide.rs:113 |
| 687 | 3 · media | sleep_remaining_minutes · Present media timing state | 1 / 1 / 1 | 27 | - | no | Keep delay and sleep countdown as independent projections | root/panels.rs:115 |
| 689 | 3 · guide | channel_logo · Decide how to display channel branding | 1 / 1 / 1 | 25 | - | yes | Inject a single guide logo projection | root/channels_list.rs:125 |
| 690 | 3 · guide | show_channel_logos · Decide how to display channel branding | 1 / 1 / 1 | 25 | - | yes | Inject a single guide logo projection | root/channels_list.rs:50 |
| 697 | 3 · playlists | hint · Project playlist information | 1 / 1 / 1 | 23 | - | yes | Pass a playlist summary to the view | root/settings_screen.rs:95 |
| 698 | 3 · playlists | summary · Project playlist information | 1 / 1 / 1 | 23 | - | yes | Pass a playlist summary to the view | root/settings_screen.rs:91 |
| 699 | 3 · channels_list | close · Enter or leave the channel list | 1 / 1 / 2 | 22 | - | yes | Inject list visibility and navigation hooks | root/organization.rs:216,252 |
| 710 | 3 · rate_match | pacing · Project current frame pacing | 1 / 1 / 1 | 21 | - | yes | Bind a pacing accessor to the player display | root/player.rs:400 |
| 719 | 3 · chrome | stats · Select chrome diagnostics or surface | 1 / 1 / 1 | 19 | - | no | Separate statistics wiring from player surface resolution | root/guide.rs:85 |
| 720 | 3 · chrome | surface · Select chrome diagnostics or surface | 1 / 1 / 1 | 19 | - | no | Separate statistics wiring from player surface resolution | root/guide.rs:22 |
| 721 | 3 · shared | picture_for_channel · Project appearance information | 1 / 1 / 1 | 18 | - | no | Keep artwork and theme projections independent | root/player.rs:29 |
| 752 | 3 · shared | theme_facts · Project appearance information | 1 / 1 / 1 | 8 | - | no | Keep artwork and theme projections independent | root/chrome.rs:36 |

</details>

<details>
<summary>Excluded cast and Chrome pilot groups · 764–788</summary>

| Rank | Category and owner | Rule or operation | Callers / files / sites | 90d | Link | Local | Recommendation | Caller locations |
|---:|---|---|---:|---:|---|---|---|---|
| 764 | 1 · cast | cast-local-eligibility | 2 / 2 / 2 | 71 | #974, Q1 | no | Replace with CastStore/CastPlayback named local-playback eligibility decision (§12.5) | root/live_tune.rs:582 root/sports_tune.rs:978 |
| 765 | 1 · runtime | cast-local-eligibility | 2 / 2 / 2 | 54 | #974, Q1 | no | Centralize runtime cast_target check inside CastStore/CastPlayback eligibility (§12.5) | root/live_tune.rs:929 root/sports_tune.rs:979 |
| 766 | 1 · cast | can play/pause replay finished local item | 1 / 1 / 1 | 91 | #974, Q1, W16 | yes | P7-3 CastPlayback::next_paused_on_toggle | playback/player.rs:1050 |
| 767 | 1 · cast | does Stop route to active cast receiver | 1 / 1 / 1 | 54 | #974, Q1, Q2, W17, W21 | yes | P7-3 CastPlayback::stop_if_casting | playback/player_keys.rs:212 |
| 768 | 1 · cast | does active cast exclude multiview offer | 1 / 1 / 1 | 51 | #974, Q1, W24 | yes | P7-3 CastPlayback::blocks_multiview_offer | playback/multiview.rs:113 |
| 769 | 1 · chrome | chrome-fullscreen-mode | 22 / 14 / 25 | 138 | §12.6 | no | Track under §12.6 chrome mode Trial C | root/channels_list.rs:157 root/guide.rs:40 root/live_tune/selection.rs:161 root/menu.rs:80 root/organization.rs:214,288 root/panels.rs:34,285 root/play_bar.rs:477,495,514 root/player.rs:212 root/rate_match.rs:125 root/recordings.rs:116 root/search.rs:104 root/sports.rs:102,142,599 root/sports_watch.rs:219,250,801,1252,1380,1490 root/vod.rs:73 |
| 770 | 3 · chrome | mode, mode_untracked · Interpret window mode | 22 / 14 / 25 | 137 | Q2 | no | See §12.6 Trial C, separate geometry, input and sampling | root/channels_list.rs:157 root/guide.rs:40 root/live_tune/selection.rs:161 root/menu.rs:80 root/organization.rs:214,288 root/panels.rs:34,285 root/play_bar.rs:477,495,514 root/player.rs:212 root/rate_match.rs:125 root/recordings.rs:116 root/search.rs:104 root/sports.rs:102,142,599 root/sports_watch.rs:219,250,801,1252,1380,1490 root/vod.rs:73 |
| 771 | 1 · chrome | Which mode owns this view or action? | 15 / 5 / 18 | 120 | - | no | Keep separately for §12.6. preserve tracked versus untracked access and test the consumer question | shell/app.rs:598,798,1045,1424,1473,1574 shell/back.rs:85,156 shell/input.rs:156,399,457,903,1027,1088,1141 shell/input/guide_actions.rs:27,72 shell/input/player_actions.rs:54 |
| 772 | 1 · chrome | is view in fullscreen mode | 14 / 10 / 16 | 122 | W14, W24, W25 | no | §12.6 Trial C named mode decision if distinct | playback/browse_playback.rs:38,296,428,446 playback/multiview.rs:587 playback/multiview/lifecycle.rs:69 playback/multiview/pointer.rs:63 playback/pip.rs:63 playback/player.rs:2414 playback/player/recover.rs:319 playback/player/resume.rs:229 playback/player/watch_time.rs:37,77 playback/player_keys.rs:91,261,269 |
| 773 | 3 · cast | is_busy · Cast eligibility and receipt of a refusal | 4 / 4 / 4 | 89 | Q1 | no | Retain distinct offer, routing and refusal paths. See §12.5 | root/chooser.rs:36 root/live_tune.rs:582 root/play_bar.rs:93 root/sports_tune.rs:978 |
| 774 | 3 · cast | refuse_local_playback · Cast eligibility and receipt of a refusal | 3 / 3 / 3 | 69 | Q1 | no | Retain distinct offer, routing and refusal paths. See §12.5 | root/live_tune.rs:588 root/recordings.rs:220 root/sports_tune.rs:980 |
| 775 | 1 · cast | cast-remote-active | 3 / 2 / 5 | 59 | Q1 | no | Track under §12.5 cast state/control consolidation | root/chooser.rs:36 root/play_bar.rs:93,103,321,326 |
| 776 | 3 · cast | is_remote · Cast eligibility and receipt of a refusal | 3 / 1 / 4 | 44 | Q1 | no | Retain distinct offer, routing and refusal paths. See §12.5 | root/play_bar.rs:103,321,326,389 |
| 777 | 1 · chrome | When may browsing focus move to preview? | 2 / 1 / 2 | 46 | - | no | Use an explicit preview-navigation query if Trial C warrants it | guide/lists.rs:840,857 |
| 778 | 1 · chrome | How should the Guide header follow the current chrome layout? | 2 / 1 / 2 | 32 | - | no | Retain as Trial C evidence about header and preview layout | guide/header.rs:127,534 |
| 779 | 1 · chrome | is auxiliary window in fullscreen | 1 / 1 / 2 | 60 | W23 | yes | §12.6 C-4 use local_chrome in scope | playback/player_windows.rs:722,829 |
| 780 | 1 · chrome | is guide shown as overlay over video | 1 / 1 / 1 | 32 | W14 | no | §12.6 Trial C / Group 3 | playback/browse_playback.rs:59 |
| 781 | 1 · chrome | snapshot view mode for external handoff restore | 1 / 1 / 1 | 28 | W19 | no | §12.6 Group 3 restore snapshot | playback/external_player.rs:150 |
| 782 | 1 · chrome | Is view fullscreen to open menu for playing channel vs guide focus? | 1 / 1 / 1 | 29 | - | yes | Chrome §12.6 excluded mode read (bundled in playback_context with playing_channel). pass target from caller | stores/menu.rs:1106 |
| 783 | 1 · chrome | Return guide focus on menu close only when not fullscreen | 1 / 1 / 1 | 29 | - | yes | Chrome §12.6 excluded mode read inside MenuStore::close | stores/menu.rs:1253 |
| 784 | 1 · chrome | Is main view fullscreen before opening channel list? | 1 / 1 / 1 | 14 | - | yes | Chrome §12.6 excluded mode read. inject Chrome mode/open gate at composition | stores/channels_list.rs:213 |
| 785 | 1 · chrome | Does the layout place video beneath the Guide? | 1 / 1 / 1 | 12 | - | no | Keep the injected Chrome layout predicate in Trial C evidence | guide/panels.rs:67 |
| 786 | 1 · chrome | Which chrome mode or layout applies? | 1 / 1 / 1 | 12 | - | no | Keep as §12.6 evidence for chrome layout and navigation | guide/panels.rs:18 |
| 787 | 1 · device | Which chrome mode or layout applies? | 1 / 1 / 1 | 2 | - | no | Keep the window-class input in the Chrome layout owner | kit/mode.rs:148 |
| 788 | 1 · settings | Which chrome mode or layout applies? | 1 / 1 / 1 | 2 | - | no | Keep as §12.6 evidence for chrome layout and navigation | kit/mode.rs:147 |

</details>

The §12.5 pilot also covers delegated playback calls at `playback/player.rs:1233,1280`, `playback/external_player.rs:280,283,408`, `playback/pip.rs:65,136` and `playback/multiview.rs:272`. These calls already delegate the rule and originate outside `root/`. They do not enter either ranking. Trial C covers mode interpretation. Chrome input modality remains in scope.

### Category 2 implicit protocols

**Dispatch on 15 December 2026, master `fa34471d8`.** The scanner reported 313 candidate pairs in 150 distinct file/function combinations. It groups calls into the same root feature. Independent reads can appear together, and a protocol spanning two owners or a native callback can escape the scan. This shortlist combines source review, controlled tests and the earlier category 3 review. The counts do not measure confirmed defects.

**Selection rule.** When omitting, repeating or reordering a step can violate an invariant, give the owner one operation that preserves it. Keep authorization and identity checks on both sides of an asynchronous wait.

| Priority and owner | Evidence on the baseline | Change and acceptance test |
|---|---|---|
| P0 · Sports · wR:p16, existing PR A | In `root/sports.rs` a channel handoff before Ready left a pending watch pointing back to the game hub. Reproduced in the row 45 scenario. | Clear the pending watch on abandonment. Give direct handoff its own operation so it supersedes the tune without restoring the previous channel. Check both paths before Ready and after a late callback. |
| P1 · Sports · wR:p16, same PR A | `root/live_tune.rs` and `root/sports_tune.rs` share responsibility for parking and restoring playback. Preventive change. | Give `LiveTuneEpoch` named transitions and retain `PriorLive` identity checks. Replace A with B, reject B and verify exactly one valid restore. A stale callback or secondary tile must never restore the main session. |
| P0 · Android · native_967 | `PlayerContract.kt:251,377` emits untagged Size and Format. A controlled replay let old metadata overwrite the current stream. Physical Media3 callback timing remains unverified. | Bind reports to the originating item or session when constructing them. Never infer identity from the current stream at delivery. Delay A across a switch to B and a same-URL reopen. Reject stale reports and accept current ones. Run Android unit, lint and validation-package device checks. |
| P1 · Recording playback · wR:p19 | `root/recordings.rs:230–235` writes the resume position after a player operation that can return early. Existing prechecks reduce exposure. Preventive change. | Pass the position into `play_recording` in `playback/player.rs`. Apply it exactly once to the accepted session. A refusal must leave the incumbent position untouched. Preserve both checkpoint checks. |
| P1 · Startup resume · casting_833 | #983 shared admission through `may_start`. Late completion still repeats in `wiring/runtime_events.rs:20–54` and `playback/player.rs:2616–2663`. Preventive change. | Share late completion in `playback/player/resume.rs`. Verify wizard, PIN cancellation and supersession before UI effects. With no guide match, combined startup keeps focus and single-source startup uses its channel fallback. Preserve early adoption. |

**Integration order.** All four changes can proceed in isolated worktrees. A separate test-only prerequisite belongs to `decision_check_review`. The wizard test in `test_support/runtime_events.rs:265,272,280` calls the removed `ChromeStore::mode_untracked`. Restore compilation while retaining the assertions. Retest affected branches on the repaired base. Recording and startup edit distinct sections of `playback/player.rs`. Land recording first, then refresh startup and verify both paths together. Sports and Android can land independently.

**Verification.** Owners use `fix-pr` through merge. Start with deterministic regression or characterization tests, review adjacent tests under `docs/test-stability.md`, and retain matched boundary delays for any flake fix. Record the before/after caller obligations, test evidence and residual risks. Run local gates, native and peer reviews, draft and ready CI, and respect head-specific approval requirements. Recheck after rebasing.

#### Wave 2 in progress

**Started 15 December 2026.** Three owners are working in parallel. The Android fix #992 is on master. The recording handoff, startup #993 and Sports #994 were combined locally with master `db6704086` for a provisional comparison. This local history stays out of PRs. Recheck against actual merged code before adopting the changes.

**Baseline.** The local simulation (`b82ec0922`) retained two identical 12-line blocks in `playback/player.rs:1257–1268,1313–1324`. This justifies testing one shared transition. The scanner went from 313 to 315 candidate pairs with 150 distinct enclosing functions on each revision. The changed pairs were all in Sports. Measure the playback extraction by comparing the two ordered sequences and their caller obligations directly.

| Candidate | Evidence on `fa34471d8` | Owner and next check |
|---|---|---|
| Leave live playback for recording or VOD | `playback/player.rs:1258–1269,1310–1321` repeats zap cancellation, browse reset, selection exit, manual tune and clearing the live identity. | wR:p19 · Characterize both paths, then extract only the common sequence. Test pending zaps, late callbacks and incumbent preservation on refusal. Keep recording leases, interruption, offsets, viewing release and fullscreen timing specific to each path. |
| Recovery completion, row 8 | `shell/startup_view.rs:261–270` fetches the current failure after a picker wait. `library_recovery.rs` already blocks concurrent actions. | wR:p18 · Require a reachable replacement failure while the picker is pending before changing completion identity. |
| Held controls, row 20 | `shell/input.rs:1043–1081` already groups keep and release actions. | wR:p17 · Require a real lost or mismatched release across an interruption. Preserve multiview capacity checks across waits. |

#### Remaining duplicated business decisions

**Audit on 15 December 2026 at `fa34471d8`.** Reconciled 520 Category 1 entries from the earlier inventory, including the pilot exclusions. Of these, 104 had multiple callers and 416 had one caller within their original grouping. Repeated a source search across feature boundaries to catch decisions split across groups. The ranking below reflects source inspection. No new production failure is established.

**Parallel dispatch on 15 December.** Start all seven assessments alongside Wave 2 in isolated worktrees against fresh master. Keep ranks 6 and 7 conditional on a measurable reduction in caller obligations. Integrate Sports A → input B → score privacy C → overlapping rank 3 changes in that order. Recheck Guide against A. Rebase and repeat verification and approval on changed heads. The Wave 2 assessment still requires integrated evidence.

| Rank | Owner | Decision and evidence | Boundary to preserve and test |
|---|---|---|---|
| 1 | wR:p19 | **Is this archive request still current?** Both Guide fallback and Sports authorization reconstruct window liveness, external request ticket and choice resolution in `playback/archive_playback.rs:217–227,285–295` (162). Put the guard beside the captured archive choice. | Recheck at PIN and dispatch. Test supersession and a removed or remapped listing. Keep Guide browse hold, playing-context handoff, Sports callback and player acceptance distinct. |
| 2 | wR:p16 | **Can this VOD screen accept a reply?** Eight checks pair store liveness with screen generation in `stores/vod.rs:1068,1090,1194,1200,1280,1304,1310,1678`. Give the store one predicate for these callbacks. | Retain checks before and after waits, plus stricter page offset, item, incarnation and writer checks. Test closed and reopened details, stale PIN, retry and trailer replies. |
| 3 | wR:p15 | **Is this live or replay-style playback?** Ten sites classify catch-up or on-demand content, or the inverse, in `playback/player_keys.rs:38,61,75`, `playback/player_panels/card.rs:96`, `root/panels.rs:292,417`, `root/play_bar.rs:258` and `stores/play_bar.rs:178,202,226` (51, 59, 66, 87, 190). Use existing playback facts or a pure playback decision. | Integrate after score privacy C. Test live, catch-up, recording, VOD and no channel. Keep timeline visibility separate from native seekability, preserve games without a channel, tracked updates and untracked key handling. Check reuse of `PlaybackFacts::is_playing_live_untracked` at `playback/browse_playback.rs:336` separately. |
| 4 | wR:p18 | **Is playlist order manual?** `shell/ports/menu.rs:55`, `shell/ports/organization.rs:64` and `wiring/settings.rs:102` each compare the global choice with `"manual"` (32). Decode once on the settings owner. | Test manual, name, added and a change while the editor is open. Read current settings at open, save and persistence. Keep labels, sort execution and write authorization distinct. |
| 5 | wR:p19 | **Which Guide list is current?** `playback/archive_playback.rs:127,172,277`, `root/live_tune.rs:420` and `root/multiview.rs:534` repeat the entry-to-identity conversion (11). Resolve against the caller's schedule snapshot on Guide. | Pair with rank 1 where local. Test group reorder and removal. Preserve `playback/external_player.rs:215` group preferences, post-PIN validation and the difference between an absent list and All. |
| 6 | wR:p17 | **When must digit entry be abandoned?** `shell/input/number.rs:11,76` repeats overlay or multiview interruption in the opening effect and timeout (12). Share the predicate locally and reconcile with input work B. | Keep both checks. Test a modal opening and closing before expiry, multiview, normal commit and Back. Preserve membership and identity checks. |
| 7 | wR:p19 | **Which destinations belong on this window’s rail?** `guide/lists.rs:85–126` repeats absent, auxiliary and main routing and VOD availability assembly (130, 185). The final filter already lives in `rail_of`. | Fold into Guide work only if the untracked path can use the same decision. Test missing surface, auxiliary Search/TV, library invalidation and absence of accidental subscriptions. |

**Retain existing boundaries.** Combined Favorites, All and per-source management choose different targets (17). Reminder refresh, foreground opening and OS notification cleanup have different lifetimes (18, 164). The picker already delegates to a live owner query (19). Keyboard affordances and number consumption differ (27). Playlist capture and writer validation protect different times (28, 145). Recovery and held controls remain in the Wave 2 assessment (8, 20). Keep the earlier Cast and Chrome pilot decisions. Leave VPN work separate.

**Acceptance.** Characterize before editing. Report decision sites before and after, show that necessary rechecks remain, and retain reactive behavior. Use the Wave 1 testing, review, CI and approval gates. Decline a change if it needs mirrored state, additional raw-fact hooks or a generic workflow abstraction.

## 12.3 Fix

- **One feature or tree per PR**, behavior-preserving. Write characterization tests before the change.
- **Use only three remedies.** A combined operation for protocols. Injection at composition for lateral calls and forwarders. Deletion for dead or redundant reads and for forwarders with no remaining callers.
- **Report per category, before and after,** in each PR. No PR may add edges in categories 1–3. Growth in categories 7–10 is expected.
- **Ratchet what you fix.** Once a category falls for a feature, add an architecture limit so it cannot regrow.

## 12.4 Exit criteria

- The scanner reports categories, and the pilot fixture reproduces the §8 table.
- Every critical finding is fixed or recorded with a reason to keep it.
- Ratchets cover categories 1–3 and 5 for each feature that was fixed.

**Non-goals.** No campaign to lower totals. No new crates or framework layers (§10). Categories 7–10 may grow.

## 12.5 First pilot: inject cast decisions into playback

**Why this one.** The work is small and the rule is already understood: Phase 4 established the policy and its characterization tests. It tests the biggest proven lever, injection at the composition root, on edges that cross features and carry raw state.

**Scope.** `playback/`'s 23 calls into `root::cast` across six files on `2c1552e3f`: `external_player.rs`, `multiview.rs`, `pip.rs`, `player.rs`, `player_keys.rs` and `player_windows.rs`. Build on the Phase 4 candidate after draft step 0. Characterize Stop routing and the AirPlay picker, but leave their behavior unchanged.

### P7-1 preliminary call inventory

Count each occurrence of `root::cast::` under `crates/iptv-app/src/playback/` on `2c1552e3f`, including multiple calls on one line. The table groups calls by function and response. These are call sites, unlike the distinct file-to-operation edges in §8. Labels await independent review.

| File and function | Lines | Calls | Primary category and response |
|---|---|---:|---|
| `external_player.rs` · `open_from` | 280, 283, 412 | 5 | 1 × 4 raw reads and 2 × 1 notifying guard. Live fallback, archive notice and silent recheck |
| `external_player.rs` · `connect_handoff` | 563 | 1 | 8 · clear interruption on handoff |
| `multiview.rs` · `availability` | 113 | 1 | 1 · remote-only availability |
| `multiview.rs` · `sports_state` | 272–274 | 3 | 1 × 2 raw reads and 2 × 1 short-circuited guard. Silent refusal |
| `pip.rs` · `playing`, `enter` | 65–66, 137 | 4 | 1 · automatic suppression and manual explanation |
| `player.rs` · `set_paused` | 1026 | 1 | 8 · route pause |
| `player.rs` · `toggle_pause` | 1050, 1054 | 2 | 1 · remote flag and current pause state determine replay or pause |
| `player.rs` · `stop_current` | 1214 | 1 | 4 · store lookup to clear interruption |
| `player.rs` · `play_recording`, `play_vod` | 1233, 1280 | 2 | 2 · standard notifying guard |
| `player_keys.rs` · `stop_playback` | 212–213 | 2 | 1 · remote read, 8 · Stop command |
| `player_windows.rs` · `player_content` | 909 | 1 | 9 · attach AirPlay picker |

**Independent reconciliation.** The historical table above used the original hand labels. The independent count and [scanner #975](https://github.com/teng-lin/patina-iptv/pull/975) at `f21b353d2` agree on 13 raw facts, four notifying guards, three other commands, one derived decision, one lookup and one wiring call. `paused_now` composes several inputs. A notifying guard is a command. Only the caller’s obligation to sequence multiple calls constitutes a protocol.

### P7-7 early measurement on the stacked branch

Start `refactor/inject-cast-playback` directly on [#974](https://github.com/teng-lin/patina-iptv/pull/974) at `c3a1ddf1b`. Use the same scanner revision for both sides. Keep the early comparison separate from the final comparison on merged master.

| Measure | #974 provisional base | P7-3 through P7-6 |
|---|---:|---:|
| Playback calls into cast | 17 in six files | Pending |
| Raw facts / decisions / commands / lookup / wiring | 3 / 6 / 6 / 1 / 1 | Pending |
| Store and root operation edges | 1,876 | Pending |
| Calls into root from outside / from playback | 1,242 / 648 | Pending |
| Root-to-root calls | 617 | Pending |
| Public root functions / forwarders | 590 / 345 | Pending |

The three raw reads control multiview availability, local replay and Stop routing. Measure added composition work and any new context lookups separately, including those outside the scanner’s inventory. Check that the change removes ownership lookups rather than moving them to the player. The six calls already removed by #974 belong to §8.

After #974 merges, retain the early head, rebase only the pilot commits onto the merged base and rerun the scan, unchanged characterization tests and matched policy trials. Use the landed comparison for adoption.

**Design.**

1. At window composition in `shell/app.rs`, where `CastStore` is created, build one `CastPlayback` capability and hand it to the playback owner, for example a `Player` field.
2. The capability exposes decisions and commands, never raw flags:
   - a derived restriction value for reactive use;
   - `refuse_local_playback() -> bool`, which queries untracked and posts the notice;
   - the few cast commands playback actually issues (stop, pause, the AirPlay picker).
3. Playback stops calling `root::cast::*`. Rendering code that genuinely needs `remote` for display reads it through the capability, labelled as a rendering read.
4. No mirrored state. The capability holds the store handle and computes on demand, or exposes a memo over the store's own signals.
5. **Delegate, don't assemble.** Every decision the capability exposes is one call to a method on the owning store, such as `CastStore::local_playback_restriction(&self)`. That method reads the store's own signals and calls the pure rule. Every other consumer of the rule, including `root::sports_tune`, calls the same method. Adding an input to the rule then touches only the rule and the store. If the capability passes raw facts from the store to a rule function, it has duplicated the rule's inputs; fix that before measuring.

**Measure.** Record the per-category counts (§12.1, or a hand count if the scanner is not ready), the §7.2 behavioral metrics and the structural totals, before and after. Rerun the Phase 4 characterization tests, plus reactive subscription tests that go through the real capability rather than an inline copy.

**Expected if the practice holds.** In `playback/`:
- categories 1, 2 and 5 fall;
- lateral calls into `root::cast` go to zero;
- the total drops, for once.

**Discard if:**
- the capability needs synchronized copies of cast state;
- it still resolves the store by owner on each call;
- it adds more wiring than it removes;
- any characterization test changes.

Record a discard as a result, like the recording gate.

**If it works.** Apply the same move to the lateral `root::chrome` and `root::guide` calls next. Leave `root::player`, playback's own feature root, for last.

### Work items

| # | Item | Deliverable | Gate |
|---|---|---|---|
| P7-1 | Baseline | Freeze a master SHA. List the 23 `playback/` → `root::cast` call sites with file, function, category (§7.1) and response (silent, notice, fallback, routing). Record the scanner totals and the per-category hand count | A reviewer outside the implementation agrees with every label |
| P7-2 | Combine query and notify | Phase 4 draft step 0: `refuse_local_playback(ui)`; drop `_untracked` where callers can wrap `untracked`. A test calls the real app query. **Implemented in #974** (open, `refactor/cast-playback-eligibility`). The pilot stacks on the reviewed head, and P7-7 measures only what P7-3 to P7-6 add | Phase 4 characterization tests unchanged; categories 2 and 6 fall |
| P7-3 | Define the capability | `CastPlayback`, holding the store handle with no copied state. It exposes the derived restriction, `refuse_local_playback()`, the cast commands playback issues (stop, pause, AirPlay picker) and the labelled rendering reads | Code review: nothing in it returns `remote` or `busy` for a decision |
| P7-4 | Wire it once | Build it in `shell/app.rs` beside `CastStore::new` and hand it to the playback owner. Keep a single wiring edge | It resolves the store once per window, not per call |
| P7-5 | Migrate the consumers | One commit per file: `pip.rs`, `external_player.rs`, `multiview.rs`, `player.rs`, `player_keys.rs`, `player_windows.rs`. Remove the `root::cast` imports | Each commit passes focused tests; architecture and catalog checks pass at the end |
| P7-6 | Delete what is left | Remove `root::cast` forwarders with no remaining callers (check play bar, chooser and other users first). Update `root-functions.tsv` and the edge inventory | No forwarder deleted while a caller remains |
| P7-7 | Measure and decide | Before and after table: categories 1, 2, 3 and 5, totals, the §7.2 behavioral metrics, and a replay of the Phase 4 Test A change on the new shape. Decide adopt, hold or discard under §11 | Discard conditions above; a single PR, draft until reviewed |

P7-2 is already implemented in the Phase 4 candidate. If it lands there, use that commit as the prerequisite for the P7-3 through P7-6 PR. Keep one commit per item and avoid replaying P7-2. P7-1 and P7-7 are recorded in this plan.

### Success criteria

Use a baseline taken **after #974 merges** for the final adoption decision, so the pilot gets credit only for what P7-3 to P7-6 add.

**Required: all must hold.**

1. **Behavior is unchanged.**
   - The Phase 4 characterization tests, the casting, PiP, multiview and external-player suites, and the architecture and catalog checks pass. The only test edits allowed are construction plumbing; no assertion changes.
   - Notices fire the same number of times and with the same text, in every refusal path.
   - A reactive test goes through the real capability: flipping `busy` while `remote` is set must recompute the value.
2. **The lateral coupling is gone, not moved.**
   - `playback/` makes zero calls into `root::cast` (23 on `2c1552e3f`) and gets no new `root::*` lookups to compensate.
   - Inside `CastPlayback`, the store is resolved once per window at construction, not per call.
   - No mirrored cast state, and no closure per raw fact.
3. **The harmful categories reach zero in `playback/`.**
   - Category 1, raw fact reads for decisions: zero. Remaining rendering reads are labelled and counted separately.
   - Category 2, protocol pairs: zero.
   - Category 6, tracked and untracked duplicates: zero.
   - Category 5: `root::cast` forwarders with no remaining callers are deleted.
4. **Totals actually fall.** These come out at or below the baseline, with total edges strictly lower:
   - store/root edges;
   - calls into root;
   - public root functions;
   - forwarders;
   - root-to-root calls.

   The new wiring in `shell/app.rs` counts against the pilot.
5. **The next change gets cheaper.**
   - Replaying Test A on the new shape edits only the cast owner and the capability, with zero `playback/` files.
   - Test B still touches one file.

**Quality bars: missing one means hold.**

- **The capability stays small.** About six operations: the derived restriction, `refuse_local_playback`, the few commands playback issues, and the labelled rendering reads. One that grows toward the full `root::cast` surface is a forwarder in disguise.
- **The PR is reviewable:** one commit per item, and a small production diff relative to the edges removed.
- **Checks pass:** wasm32 and Android, plus native PiP and a physical cast check before adoption, the same gate as Phase 4.

| Result | Decision |
|---|---|
| All required criteria and quality bars met | **Adopt.** Write the recipe down and apply it to `root::chrome`, then `root::guide` |
| Criteria 1–3 met, but totals flat or Test A not improved | **Hold.** The coupling is cleaner, but the practice did not pay off here; find out why before expanding |
| A discard condition hit (above) | **Discard,** and record it as a result |

**What success proves.** Injecting decisions and commands at the window's composition point removes cross-feature coupling in this codebase, for one small, well-understood rule. It does not prove the approach scales. Treat `root::chrome` (91 calls) as the confirmation run before making injection the standard pattern.

## 12.6 Confirmation run: `root::chrome`

**Why chrome, and what it tests.** Cast (§12.5) tests injection where a repeated *rule* hides behind the calls. Chrome tests the purely mechanical case: many lookups of a stable, window-level owner with almost no duplicated policy. If injection lowers counts here as well, it is the general pattern. If it only moves lookups around, the rule becomes "inject where views are built, and leave the per-call lookup elsewhere".

By balanced coupling (§12, Approach), chrome is low cost. Its two files had 11 commits in 90 days, against 34 for cast's. So this run is about mechanical coupling and the API surface, not a known source of defects. Keep it small, and stop early if it does not pay.

### Baseline on master `b9f4a5eb5`

`playback/` names `root::chrome` 91 times in 14 files. 22 of those are the `ChromeCommand` type inside `apply` calls, which leaves **69 call sites**.

| Use | Calls | Category (§7.1) | Notes |
|---|---:|---|---|
| `apply(ChromeCommand::ApplyMode(action))` | 21 | 8 · delegated command | Mode changes already go through the `kit/mode.rs` state machine (`ReturnToBrowse`, `EnterFullscreen`, …). Healthy |
| `mode` and `mode_untracked` | 21 | 1 or stable fact (decided by Trial C) | About 18 compare with `ViewMode::Fullscreen`, 1 with `Overlay`, 2 pass the value on |
| `touched` | 11 | 8 · command | 8 in `multiview/pointer.rs` |
| `kit` | 8 | 9 · wiring, by lookup | All in `player_windows.rs` view construction |
| `keys_shown` | 5 | 1 · input fact used for decisions | `multiview`, `seek`, `pointer` |
| `build_chrome_store`, `pointer_down`, input commands | 3+ | 9 · wiring / 8 · command | Player windows build their own chrome store |
| `mode_untracked` and `mode`, tracked and untracked pairs | — | 6 · variant duplication | The same split as cast |

The largest files are `player_windows.rs` (22), `player.rs` (13), `multiview/pointer.rs` (10), `player_keys.rs` (8), and then `player/resume.rs`, `multiview/lifecycle.rs` and `browse_playback.rs` (7 each).

### The trap: lookup substitution

Most playback functions take only `ui: Owner`. Putting a chrome handle in `Player` would turn `root::chrome::mode(ui)` into `root::player::try_player(ui)?.chrome.mode()`. Chrome edges fall, player edges rise, and nothing improves. **Count all calls into root from `playback/`, not just calls into chrome.** A site counts as migrated only if it reaches chrome without any new lookup.

### Design rule

Sort the 69 sites into three groups before changing anything:

1. **Built with the view** (closures and handlers created in `player_windows.rs`, `multiview/pointer.rs` and similar). Capture a chrome handle once, where the view is built. This is a pure win: N lookups become one wiring edge.
2. **Already holding a per-window value** such as `Player`, `Tune` or a store. Read chrome through what the site already has, if it carries a handle.
3. **Free functions with only `ui`.** Leave them on the lookup in this run. Moving them means a context parameter, which is a signature migration with its own costs (owner parameters, the risk of a god context). Record their count as the remaining cost.

Expose a narrow handle, never the store: mode questions, `keys_shown`, `touched`, `pointer_down`, mode actions and `kit`, which is what playback uses. No mirrored state; the handle holds the store and reads its signals.

Apply the §12.5 delegate rule. If Trial C finds distinct questions, the named decisions (`video_primary()`, `ui_hidden()`, …) are methods on `ChromeStore`, computed from its own mode state. The handle forwards each one in a single call, and callers outside playback use the same methods. The handle never takes `mode()` and compares it.

### Trials

- **Trial C — is "full screen" one question or several?** Add a hypothetical view mode in which video also fills the screen (for example a compact theater mode). On a scratch branch, count which `mode == Fullscreen` sites have to change and *why*: "video covers the screen", "UI hidden", "keys go to the player", "count watch time". If they split into different questions, the mode reads are category 1 (a hidden rule repeated about 18 times), and the remedy is named decision methods such as `video_primary()` and `ui_hidden()`. That is a behavioral gain, not just a mechanical one. If they are one question, they are stable fact reads and should be left alone. Either result is useful. Never ship the trial mode.
- **Trial D — control.** Change what `touched` does, for example by also resetting an idle timer. This must stay inside chrome on both designs. If the injected design needs playback edits, the handle is leaking.

### Work items

| # | Item | Deliverable | Gate |
|---|---|---|---|
| C-1 | Baseline | Freeze a master SHA. Label all 69 sites with their group (1–3), category and file. Record totals for calls from `playback/` into *all* of root, owner parameters, and public root functions and forwarders in `root/chrome.rs` | A reviewer outside the implementation agrees with the labels |
| C-2 | Trial C | Scratch-branch count of `== Fullscreen` sites by underlying question | Decide whether the mode reads are a rule or a stable fact before C-3 |
| C-3 | Handle | A narrow chrome handle for playback, plus named mode decisions only if C-2 found distinct questions | Nothing exposes the store; no mirrored state |
| C-4 | Group 1 migration | Capture the handle at view construction in `player_windows.rs`, `multiview/pointer.rs` and the other view builders. One commit per file | No new lookups anywhere; focused tests pass |
| C-5 | Group 2 migration | Sites that already hold a per-window value read through it | The same gate as C-4 |
| C-6 | Delete | Remove chrome root functions with no remaining callers, including tracked and untracked duplicates where callers can wrap `untracked` | No deletion while a caller remains |
| C-7 | Measure and decide | Before and after table (below), Trial D replayed on both designs | Decide under §11 |

C-3 to C-6 ship as one draft PR, one commit per item. Run it only after §12.5 has been decided. If cast was discarded, find out why before starting chrome.

### Success criteria

**Required.**

1. **Behavior unchanged.** The playback, multiview, player-window, PiP, key, pointer and touch, and guide preview suites pass with no assertion changes. A reactive test through the handle shows that view closures still update when the mode changes.
2. **No lookup substitution.** Calls from `playback/` into *all* of root fall by at least the number of migrated chrome calls. A site that adds any other root lookup does not count.
3. **Groups 1 and 2 reach zero chrome lookups.** Group 3 may remain; record its count as the measured cost of not having a context parameter.
4. **Totals fall.** Calls into root, store/root edges, and public root functions and forwarders in `root/chrome.rs` all fall, with the new wiring counted.
5. **Trial D stays inside chrome** on the injected design.

**Quality bars.**

- The handle has no more operations than playback uses today (about ten).
- No context object carries more than chrome.
- wasm32, Android and the desktop player-window checks pass.

| Result | Decision |
|---|---|
| Required criteria met, and cast (§12.5) adopted | **Adopt injection at view construction as the standard pattern.** Write the recipe down. Apply it to `root::guide` next |
| Groups 1–2 succeed, but group 3 dominates the remaining calls | **Adopt for view construction only.** Open a separate, measured decision about a narrow per-window context parameter for free functions; do not expand by default |
| Lookup substitution, or totals flat | **Discard injection for stable owners.** Keep per-call lookup for low-volatility context, and spend Phase 7 effort only on categories 1–3 |
| Trial C finds distinct questions | Regardless of the above, adopt the named mode decisions as a category 1 fix. Pursue them as their own small PR if injection is discarded |

### Experiment readout · hold general adoption

**Keep the separate mode decisions. Hold the injection rollout.** Trial C showed that video geometry, input ownership and eligibility for watch credit can change independently. Let ChromeStore answer its own layout and control questions. Playback still owns watch-session validity, sampling and accumulation. Do not start a Guide migration from this result.

The scratch branches used #975 at `a1c923a41` with #974 merged. The view variant is `1dfc01d89`. The cumulative Player variant is `e336c6008`, followed by a module-order change at `aff36f94e`. The earlier 69 calls included three fixture calls. Counts below cover production calls except for the scanner and architecture totals, which use their own fixed inventories.

| Metric | Baseline | View capture | View plus Player |
|---|---:|---:|---:|
| Playback calls into Chrome | 66 | 49 | 36 |
| Group 1 · view construction | 30 | 13 | 13 |
| Group 2 · existing per-window value | 11 | 11 | 0 |
| Group 3 · owner-only functions | 25 | 25 | 23 |
| Playback calls into all root features, independently resolved | 606 | 589 | 575 |
| Scanner playback tokens excluding constructors | 579 | 562 | 548 |
| Store and root edges, including wiring | 1,876 | 1,872 | 1,862 |
| Crossings | 1,519 | 1,512 | 1,513 |
| Owner parameters | 1,035 | 1,034 | 1,034 |
| Chrome public functions / forwarders | 28 / 23 | 27 / 22 | 27 / 22 |

**Gate 3 fails.** Thirteen original construction sites remain. Eight are in `multiview/pointer.rs`, two in `multiview/lifecycle.rs`, two in `player/watch_time.rs` and one in `player_windows.rs`. Preserve the touch workflow and distinguish watch eligibility from control visibility. The 23 remaining owner-only calls are permitted. The broader version also requires binding a new optional handle after Player construction. Missing a bind can silently drop a command. This violates the construction rule in §12 even if the total edge count falls.

**Gates 2 and 4 pass at source level.** Thirty Chrome calls disappeared and all playback calls into root fell by 31. The extra reduction is a repeated Player lookup. Two migrated touch sites still enter the original touch workflow via a callback. These counts measure source dependencies. No runtime speedup was measured. The second variant adds one crossing relative to view capture. The scanner also does not charge every new handle method as a forwarding edge.

**Behavior checks.** Trial C ran 47 tests on the hypothetical theater design. Reverting only the focus flush behavior broke watch ordering while geometry and input checks stayed green. Trial D added an owner-local touch epoch on the control and both variants. It needed one production file and zero playback edits each time, satisfying gate 5. It models a reset without measuring real timer expiry. The reactive test exercised the actual handle and observed a mode change in each direction.

**Verification scope.** The cumulative variant passed 719 library tests and 309 selected app checks. Two catalog printing utilities were ignored and 738 cases were filtered out. Android and wasm build checks passed. Physical-device behavior and native rendering remain unverified. These are local experiments. Evidence is in `target/operation-audit/team/phase7/chrome/` under `implementation.md`, `verification.md`, `p17.md` and `p19.md`.


---

# Phase 8 — Layer ownership

**Integration checkpoint · 15 December, master `ce691efc2`.** Guide #1008, Sports #1009 and parental settings #1010 (06) merged. #1011 passed integrated parental and architecture checks locally. Experiments 04, 05 and 07 are published as #1019, #1018 and #1017. Keep 01 and 02 deferred.

**Initial audit, 15 December 2026, master `fa34471d8`.** Guide browsing policy and Sports recording lookup each had one app implementation. See [pilot results](#pilot-evidence-and-remaining-ownership-findings) and the [16 remaining candidates](#residual-layer-audit). Moving either rule must make an isolated policy change easier to verify. The §9 recording request builder stays in place.

## P8.1–P8.3 Ownership findings

The audit traced 18 selected areas through callers and existing owners. It sampled high-impact decisions from §6.1 and §12.2. Counts describe the sample. The original sample preceded both pilots and established no new production defect.

| Disposition | Areas | Recommendation |
|---|---:|---|
| Pilot | 2 | Guide playback policy in presentation, then Sports recording occurrence lookup in runtime. |
| Existing queue | 6 | Keep the seven [ranked decisions](#remaining-duplicated-business-decisions) with their current owners. Digit interruption and rail routing share one inventory row. Reassess after integration. |
| Conditional | 5 | Record-now duration, occurrence matching, playlist snapshot identity, Sports privacy and input precedence. Require demonstrated change cost or a second consumer. |
| Retain | 5 | Settings authorization, Cast refusal, Schedule eligibility, startup resume and recording admission already have meaningful boundaries. |

**A useful test for ownership.** A rule that decides what the viewer sees or what a key means belongs near the presentation state using it. A rule that resolves current catalog data or controls a write belongs near runtime’s authoritative state. Core and settings can own pure domain rules. The app reads reactive signals, checks window lifetime and delivers effects. A second check after a wait can be essential even when both checks call the same rule.

Three examples show why a mechanical move is risky.

- `iptv-presentation/src/vod.rs:678` already checks open state and generation. The eight VOD callbacks also need the NSH owner to be alive. Keep that combination in the app.
- `iptv-runtime/src/data/admission.rs:169` requires an exact playlist match. In `data/library.rs:350–368`, a FIFO submission can proceed without an installed snapshot, while an installed snapshot missing the row rejects it. Preserve these different contracts and the final writer check.
- `iptv-app/src/stores/recordings.rs:493–512` checks whether a job covers the current instant before starting another. `iptv-presentation/src/recording.rs:384` keeps a still-recording job actionable after its planned end. The recording menu also needs an exact occurrence match at `stores/recordings.rs:49`. Preserve all three questions.

## P8.4 Pilot designs

**A · Guide browsing policy.** At `iptv-app/src/playback/browse_playback.rs:95–160`, the app decides autoplay support, switch delay, fullscreen timeout and whether the guide stays open. Presentation already owns `browse_playback::Policy` and its timed state machine (`iptv-presentation/src/browse_playback.rs:20,96,163`). It also knows which keys the host supports (`capabilities.rs:47`) and already depends on settings.

Build the base policy in presentation from the existing settings, host and optional surface. Use the same support decision for `wiring/settings_offer.rs:453` and retain the shared delay used by `root/sports_tune.rs:659`. Keep signal subscriptions, the autoplay hold, game-guide and placeholder exclusions, timers and dispatch in the app. Preserve the settings offer’s own context.

- Characterize TV, desktop, phone and tablet, including connected keys, preview versus overlay, Player exclusion, zero delay and timeout. Start with the existing device test at `playback/browse_playback.rs:584`. Keep an app test for reactive input changes and a delayed tune after source replacement.
- Replay a hypothetical change to which handheld inputs qualify for autoplay. Aim for one presentation implementation, no app production edits and unchanged unrelated Sports and player behavior.

**B · Sports recording occurrence lookup.** The offer and post-approval paths already share `sports_origin` at `iptv-app/src/root/recordings.rs:141`. It resolves a channel and compares an exact Sports start against a minute-wide Guide cell. Runtime already resolves the current row, captures the exact recording target and validates a live approval at `iptv-runtime/src/sports.rs:1195,1201,1399`.

Explore one runtime query returning the row and guide minute information needed by the app, using one schedule snapshot. Keep menu `Origin` out of runtime. Preserve both time inputs to `iptv-core/src/guide.rs:317`. Real schedules use wall time and synthetic schedules use elapsed display time. Keep the original second-accurate target captured before approval. Window, fullscreen session, PIN continuation and notices stay in the app. The offer never grants admission. Keep the approved-row check and the writer’s independent validation.

- Test offsets 0, 59 and 60 seconds relative to the cell start, hidden or replaced channels, group changes, a late PIN, a changed fullscreen session and both clock modes.
- Replay a change to Guide-cell matching alone. Aim for zero edits to UI consumers. Stop if the query duplicates proof validation, adds a second schedule read, or requires a new app-to-runtime callback protocol.

### Proposed contracts and call sites

The names below illustrate the boundary. Choose final names against the integrated code.

| Pilot | Proposed contract | What to remove from app callers | What must remain observable |
|---|---|---|---|
| A · presentation | `Policy::for_surface(settings, host, surface)` returns the existing `Policy`. A shared autoplay support query also serves the settings view. | Device and setting comparisons inside the app’s base policy builder. Delegate the Sports delay to the same interpretation of the setting. | A keyboard connecting or disconnecting updates the offer and the next browse decision. A held preview stays held. A pending tune cannot transfer to a replacement source. |
| B · runtime | `Runtime::sports_recording_occurrence(choice, wall_unix, shown_secs)` returns an optional match with channel row, program start minute and current guide minute. | The app’s lookup of the current row, second schedule fetch and minute-cell comparison in `sports_origin`. Map the returned values to the existing menu type locally. | A match describes the current display cell only. Preserve the exact target captured before the wait, revalidate the approved row and refuse a replacement airing at the writer. |

For B, an airing that starts at 12:00:59 matches a Guide cell starting at 12:00:00. An airing starting at 12:01:00 falls outside that cell. Return no match for the latter. Keep the exact start time through PIN approval and submission so the writer can verify the airing the viewer chose.

### Delivery order and proof

1. **Freeze each baseline.** Begin on fresh master in separate worktrees. Repeat affected checks after integrating overlapping ranked decisions. If a pilot’s rule already moved, record the resulting boundary and skip duplicate implementation.
2. **Characterize before moving code.** Use synthetic inputs and run the same cases on both revisions. Keep the app scenarios for subscriptions, cancellation and replacement. Move pure policy coverage to the owning crate.
3. **Evaluate A.** In a scratch replay, change handheld autoplay eligibility. Check both the settings offer and browsing outcome. As a control, change only the app’s preview hold. The portable policy should stay untouched for the control.
4. **Evaluate B separately.** Replay a Guide-cell matching change and verify that only runtime production code changes. As a control, change only the refusal notice. The runtime query and writer should stay untouched for the control.
5. **Record each outcome independently.** Remove the hypothetical changes before proposing a production PR. Keep one feature per PR and use the existing review, CI and approval rules.

| Evidence to record | Guide policy | Sports recording |
|---|---|---|
| Baseline | One app policy builder and a settings consumer. Existing portable timer state machine. | One app helper shared by the offer and post-approval paths. Runtime already captures exact targets. |
| Candidate target | One portable rule, zero app production edits for the shared replay. | One schedule snapshot per lookup, zero app production edits for the shared replay. |
| Mandatory control | No loss of reactive updates or change to unrelated Sports delay. | No loss of PIN, session, approval or writer checks. |
| Status | Implementation assigned to wR:p1C. Coordinate with rank 3 and #1002. | Implementation assigned to wR:p1D. Reconcile Sports tests and generated inventory. |

**Parallel implementation, 15 December.** The baseline authors now own both moves through verification and review. p17 and p19 retain their other assignments. p1B continues the separate playlist identity investigation. At d530073ab, Guide already had one eligibility rule shared by settings and browsing. Sports already had one lookup used before and after approval. Its two synchronous schedule reads clone a handle. The aim is a single snapshot and a testable decision, with no claim of duplicate database work. Compare each candidate independently to the same tests on its own base. Record actual results before adoption.

### Extended ownership audit at d530073ab

After #996 and #993 merged, a textual screen covered all 399 Rust files under iptv-app/src. It flagged 202 files including tests. Reviewers traced selected paths beyond the original 18 areas and independently challenged the proposed moves. The nine results below are source findings. The nine candidates in this table remain separate from the five dispatched [residual experiments](#residual-layer-audit). The detailed local report, replay cases and source references are in `target/operation-audit/structural-ecc593e6c/phase8-d530073ab/report.md` in the audit worktree.

| Priority | Candidate | Recommendation and decisive check |
|---|---|---|
| 1 | Sports search labels, root/sports.rs:316–353 | Evaluate classification and ranking beside presentation SportsWatch. A broadcast can start before kickoff. Preserve lazy replay queries. |
| 2 | Favorites provider order, stores/organization.rs:975–989 | Combine lookup and scoped save in runtime. Switch playlists during lookup and verify no write. Preserve other playlists’ slots. |
| 3 | Saved Sports notification, wiring/runtime_events/sports_reminders.rs:279–320 | Evaluate a runtime lookup preserving original identity, projected availability and post-query validation. Corrected kickoff remains tappable. |
| 4 | Search index preparation, shell/ports/search.rs:110–183 | Conditional. Preserve the in-memory fallback and strict authority for stored sources. Keep screen installation in app. |
| 5 | Sports feed preference, stores/sports.rs:2111–2155,2434–2487 | Conditional. Test trust before preference and distinguish panel order from snapshot order. |
| 6 | Open multiview session, playback/multiview.rs:112–129 | Conditional. Model the existing-session exception in presentation only if capacity and admission stay unchanged. |
| 7 | Shortcut consent, stores/remote_editor.rs:256–355 | Hold. Unrelated restored bindings affect Reset and Replace differently. |
| 8 | Sports guide fallback, guide/lists.rs:223–280 | Hold until a second consumer needs the same visibility-filtered ordering. |
| 9 | Menu scope, stores/menu.rs:511–581 | Hold. Recent management and combined Favorites reordering require different scopes. |

**Earlier playlist identity candidate (decision rank 8).** Reuse the strict comparison in runtime data/admission.rs:169–171 where the expected identity is mandatory. Keep optional EPG expectations, FIFO submission without a loaded snapshot and final writer checks distinct. This remains separate from the nine new findings.

### Pilot evidence and remaining ownership findings

**15 December 2026 · base `0ffea4f9a`.** This table records the pre-merge pilot evidence. Both pilots subsequently merged. The counts below distinguish a policy change after migration from the initial cost of moving the code. The initial 18 areas, nine follow-up candidates and 16 observations here use different scopes and should not be added together as a defect count.

| Work | What the experiment shows | Remaining decision |
|---|---|---|
| A · Guide browse policy, p1C | On `898ac40fc`, changing handheld eligibility touched one presentation rule and **zero app production files**, down from one. Two app tests and one portable test detected the change. The preview-hold control affected only the app. Restored runs passed 8 app and 9 portable tests. Eight headless cases, portable builds and wasm also passed. | Favor adoption if final checks hold. An architecture check caught a test clock using UNIX_EPOCH. Candidate `f79b03950` uses the manual host clock. Verify the revised commit and retain subscriptions and cancellation in the app. |
| B · Sports recording lookup, p1D | The app now calls `Runtime::sports_recording_occurrence`. Successful lookup reads **one schedule snapshot instead of two**. These were handle reads, not database queries. Baseline 11/11, four NSH-free runtime tests and Sports suites passed. Both revisions detected the +59-second mutation. The wider suites passed 34 runtime Sports, 32 app Sports and 10 store tests. The refusal notice stayed local. | Favor adoption if the final checks hold. The elapsed clock is sampled lazily. Preserve exact seconds, both clock modes, the approved row, fullscreen session and independent writer validation. |
| Earlier decision rank 8 · playlist identity, p1B | At `d530073ab`, strict comparisons in two app ports fell from two to zero. A change to the comparison touched zero app production files instead of two. One runtime and 18 app tests passed on each of baseline, candidate and replay. | Recheck narrow runtime reuse after integration. The scratch change was removed. Optional EPG expectations, FIFO startup and final writer checks retain their own contracts. |

#### Residual layer audit

Four reviewers traced **16 additional candidates**. Two are deferred by user direction, five are active migration experiments, six need more evidence and three should stay put for now. These are source observations. The suggested tests below have not yet established new production defects. Caller paths start in `crates/iptv-app/src/`. Destinations refer to existing crates.

| ID | App decision and source | Proposed owner and reason | Test or boundary to preserve |
|---|---|---|---|
| 01 | Add a Sports reminder at kickoff · `stores/sports.rs:2266–2282,2763–2768` | **Deferred.** Runtime `sports/reminders.rs:554–574` normalizes an official live event only before kickoff. Core `sports/reminders.rs:51–76` excludes live events from new alarms. The UI can offer Add at equality. | At kickoff −1, 0 and +1 second compare offer, persistence and alarm for scheduled and live events. Preserve cancellation, permission handling and already-due alarms. |
| 02 | Multiview stream allowance · `playback/multiview.rs:82–97` | **Deferred.** Compare the UI estimate with runtime `recordings/shared.rs:551–568`. Both cap a setting against provider data, but runtime can know an additional recorded limit. | Exercise automatic, explicit cap, lower provider limit, changed source and no active channel. Distinguish unknown capacity from actual admission. Keep reactive reads local. |
| 03 | Custom-group protection · `shell/ports/custom_groups.rs:26–28,102–116` | **Dispatched to wR:p1B.** Runtime parental policy should decide the required guard. Centralize custom target encoding beside core parental targets. | Blocked group, absent grant and source replacement during PIN. Keep prompts and writer validation independent. |
| 04 | Guide source assignment · `stores/guide_assign.rs:157,296–298,435–465` | **wR:p1F took over from wR:p16 at 295434ab7.** Presentation `library/guide_assign.rs` already owns the current binding and picker. Derive assignment presence and selected state there. | Empty candidates with an existing override must still allow clearing it. Preserve Automatic and No guide data as different choices. |
| 05 | Search in a secondary window · `stores/search.rs:710–715` | **wR:p1G took over from wR:p15 at 482b58f62.** Presentation `search/selection.rs` already chooses an outcome. Express replay capability in that decision instead of rewriting CatchUp to Details afterward. | Main and secondary windows select the same archived hit. Preserve live results, timing refresh and execution in app. |
| 06 | Parental setting by content type · `shell/ports/parental.rs:50–59` | **Dispatched to wR:p19.** Runtime `parental.rs` can select the correct protection setting alongside the policy read. | Test live and VOD independently, failure to save and unchanged unrelated settings. Keep consent and feedback in the UI. |
| 07 | Guide choices sent by device sync · `stores/device_sync/live.rs:56–61` | **wR:p1H took over from wR:p18 at 076b33e45.** Put the outbound projection beside runtime `sync.rs:984–1009`, which already applies incoming choices. | Round-trip all combinations of the three visibility flags. Exclude unrelated settings. Keep connection and progress UI local. |
| 08 | VOD checkpoints and completion · `root/vod.rs:84–169` | **Conditional.** Core progress and runtime `vod.rs:1320–1368` own progress and provider reporting. Separate policy from the observation loop. | Compare partial viewing, end, series completion and replacement. Keep timers and native observations local. |
| 09 | Provider-specific VOD recovery · `playback/on_demand.rs:24–45,130–150`, `playback/player/recover.rs:235–244` | **Conditional.** Runtime VOD should choose stream preferences. Presentation owns timeline semantics. | Seek before offset, end without observation and format fallback. Preserve native seek execution and avoid duplicate progress reports. |
| 10 | VOD source eligibility · `root/vod.rs:181–248` | **Conditional.** Runtime imports should supply provider capabilities and import outcomes. Presentation `vod/library.rs` maps them to library state. | Compare disabled imports, provider overrides and embedded-series failures. Keep localized messages in app. |
| 11 | Sports expiry, reuse and retry · `playback/player/airing.rs:85–107,181–229`, `playback/player/recover.rs:270–283,308–341` | **Conditional.** Runtime Sports can compare authorized alternatives and expiry. Presentation owns playback health. | Revisit after cancellation and replay-privacy changes. Test expired airing, changed identity and failed alternative. Keep session and player commands local. |
| 12 | Fixture absence certification · `stores/sports.rs:1902–1907,1942–2011,2025–2072` | **Conditional.** Runtime Sports snapshot can interpret coverage and participant evidence for rows, activation and explanatory text. | Partial weeks, suppressed matchups, team aliases and interval edges. Keep an idle club distinct from a confirmed bye. |
| 13 | Remote binding eligibility · `shell/keymap.rs:30–76` | **Conditional.** Navigation already owns keymaps and remapping. Test a pure capability filter and PlayPause override query there. | Compare profile, strip, recording capability and explicit overrides. Keep native event capture and dispatch local. This is separate from editor consent. |
| 14 | Backup format routing · `stores/backup.rs:475–481` | **Hold.** Runtime backup readers can validate file contents. A filename hint is a UI concern until the intended import behavior is clear. | Compare a renamed valid archive, misleading suffix and an invalid header. Preserve confirmation before restore. |
| 15 | Guide recording badge · `root/guide.rs:107`, `stores/recordings.rs:339–359` | **Hold.** Consider a dedicated presentation query only if another consumer needs the same overlap rule. | Test touching intervals, zero bytes, retired sources and overruns. The existing active-recording action has different semantics. |
| 16 | Protected-network casting · `host/native/casting/direct.rs:75–78` | **Hold outside this campaign.** The audit flagged a possible policy split between runtime authorization and host enforcement. Leave #955 untouched. | Preserve native enforcement. No migration or change to the VPN branch is authorized here. |

**Dispatch on 15 December.** The user deferred 01 and 02. Neither blocks the five experiments. Start 03–07 in parallel in separate worktrees from `0ffea4f9a`. Items 03 and 06 share runtime parental policy. Integrate 06 first, then recheck 03 against it with independent authorization review. The other three can integrate independently. Compare the same policy change before and after migration, verify the UI-only control stays local and record behavior, caller obligations and wiring. Hold candidates that do not improve ownership. Keep 08–13 conditional and 14–16 on hold.

**Keep in the app.** Reactive subscriptions, native event capture, window and player lifetimes, rendering, permission prompts, task cancellation and post-wait delivery checks remain local. Keep final admission, authorization and persistence checks with the authoritative operation. A similar-looking check can protect a different moment or a different decision.

**Evidence.** In the coordinator worktree, `target/operation-audit/structural-ecc593e6c/phase8-d530073ab/` contains the pilot status files and `p1B.md`. Its `residual/` directory contains the detailed reports. Playback is in `p15.md`, library and sources in `p16.md`, settings and input in `p18.md`, and Sports and recording in `sports.md`. The directory name identifies the first audit. The residual review used `0ffea4f9a`.

#### Layer migration wave 2 · queued 15 December

The six conditional rows 08–13 are queued behind current assignments. The initial source check used `7dc0c3f4f`. Refresh against integrated master when each lane starts. Read-only comparisons may run in parallel. Sequence edits to shared files as shown below.

| ID | Owner | Proposed destination and decisive test | Implementation order |
|---|---|---|---|
| 08 | p19 | Core progress policy and runtime reporting. Change the completion threshold once and check partial, finished and replaced sessions for duplicate reports. | First VOD trial. Keep timers and observations in the app. |
| 12 | p1D | Runtime Sports snapshot. Change the coverage rule once and distinguish an incomplete week from a confirmed bye across local midnight and DST. | First Sports trial. Reconcile with active Sports edits. |
| 13 | p17 | Navigation. Replay a capability change across keymap construction and PlayPause overrides while editor consent stays unchanged. | After input ownership B. |
| 10 | p1B | Runtime source capabilities and presentation library state. Change provider eligibility without app edits. Keep localized errors local. | After 08 is resolved in `root/vod.rs`. |
| 09 | p19 | Runtime stream preferences and presentation timeline semantics. Exercise offset seek, fallback and missing final observation. | After 08. Coordinate `recover.rs` with 11. |
| 11 | p1D | Runtime alternative eligibility and presentation playback health. Cross expiry during retry and reject a replaced airing. | After 09 is resolved and score privacy is integrated. #1007 already merged. |

Record trial or hold, source paths, baseline and proposed replay in the coordinator worktree under `target/operation-audit/structural-ecc593e6c/phase8-d530073ab/residual/wave2/`. Apply P8.5–P8.7 before adopting any move. Keep the Phase 9 Favorites feasibility study separate. Rows 01–02 remain deferred and 14–16 stay on hold.

#### Layer migration wave 3 · read-only audit

Three reviewers assessed candidates from the extended ownership audit on `7dc0c3f4f`. Sports Search and Saved Sports notification trials were released. Favorites remains on hold. Reports go in the coordinator worktree under `target/operation-audit/structural-ecc593e6c/phase8-d530073ab/residual/wave3/`.

| Reviewer | Candidate | Question to resolve |
|---|---|---|
| p15 | Restore Favorites to provider order | Building on p1B’s Phase 9 findings, can runtime combine lookup and scoped save while preserving hidden slots and rejecting a replaced playlist at the writer? |
| p16 | Open a saved Sports notification | Can runtime resolve a corrected kickoff and reject removed or cancelled events while the app retains window and feature checks? |
| p18 | Classify and rank Sports search results | Can presentation own the decision without eager replay queries or changes to early broadcasts, expiry or score privacy? |

**Favorites on hold.** The Phase 9 characterization at `7dc0c3f4f` reproduced a stale reset at the runtime boundary. After a playlist was replaced with the same numeric ID and a different UID, the old result reordered the replacement in SQLite. The ordinary UI reset passed. The replacement sequence has not been demonstrated through the UI. Verify that path separately and require a regression that leaves the replacement untouched before adopting the consolidation. See `phase9-7dc0c3f4f/p15-runtime.log` and `p15-ui.log` under the structural audit directory.

Compare the existing caller steps with the proposed owner, identify an NSH-free test and describe a matched policy change. Record a trial, hold or retain recommendation. Keep confirmed defects separate from risks inferred from source. Review all three reports before choosing experiments.

## P8.5–P8.7 Adoption and enforcement

Run both implementations in parallel with the existing work. Refresh the audit against the integrated SHA before adoption. Characterize the original code, then compare each pilot independently against that base. Record rule owners, app production files touched by the replay, tests runnable without NSH, caller steps, category 1–3 edges and new wiring. Count the whole feature, including adapters.

Adopt only if behavior holds, the change becomes independently testable and caller obligations or change propagation improve without additional harmful coupling. Run portable crate tests, the applicable wasm checks, affected app scenarios, architecture and catalog checks. Keep the existing review and CI gates. If adopted, protect the tested rule with a focused regression and check for the specific retired app implementation in the existing architecture suite. Avoid a blanket limit on app file size or import counts.

---

# Phase 9 — Store responsibility audit

**Source audit complete on 15 December at `7dc0c3f4f`.** The four feature reports and registry review account for all 36 reactive handles. Main windows have 35 slots including Picker. SportsStore is installed separately. Of the 16 secondary-window handles, only SharedStore and PlayerWindowsStore are shared as whole handles. The other 14 are local. Keep reactive stores in `iptv-app`. Move individual decisions or operations when another owner can enforce the rule. Device coverage and the follow-ups below remain open.

| Audit owner | Assigned stores |
|---|---|
| p19 | Recordings, VOD, Sports, parental, custom groups, device sync, backup, settings |
| p1B | Organization, playlists, Favorites editor, wizard, channel list, EPG sources, chooser. Assess restoring Favorites to provider order. |
| p1C | Guide, assignment, inspection, repair, search, chrome, panels, menu, picker |
| p1D | Player, player windows, multiview, cast, external player, rate matching, media, PiP, play bar, remote editor, updates |
| Native registry reviewer | SharedStore, cross-window ownership, registry coverage and remaining stores constructed elsewhere |

The read-only reports live under `target/operation-audit/structural-ecc593e6c/phase9-7dc0c3f4f/` in the coordinator worktree. Reconcile all 35 main-window handles, secondary lifetimes and additional stores. Apply the [timing and gesture checks](#audit-timing-and-gesture-identity-across-workflows). Link existing Phase 8 candidates before ranking any new work. Phase 10 remains planned.

## P9.1 Inventory every production store

At `beaa97158`, `crates/iptv-app/src/stores/window.rs:44–80,179–196` lists 35 main-window handles including one picker. Sixteen handles are available to secondary windows. Availability in both contexts does not establish that the windows share the same instance. Refresh these counts on the audit revision and include stores constructed outside the registry. Count a handle once and record its actual lifetime.

For each store, trace at least one normal entry point through completion and a relevant failure, cancellation or replacement path. Record source references, current and proposed owners, state lifetime, existing tests and a disposition of **retain**, **trial**, **defer** or **already covered**.

| Question | Evidence to capture |
|---|---|
| Which state is authoritative? | Identify who can change it, who persists it and who validates it at execution. |
| Does the store duplicate that state? | Separate independently writable copies from read-only projections, revision signals and intentional per-window drafts. Trace invalidation and disposal. |
| Must callers know an operation sequence? | List the ordered calls, what fails if one is omitted and which owner can preserve the invariant across waits. |
| Which decisions can run without NSH? | Identify the smallest testable rule. Prefer core for domain semantics, presentation for screen decisions and runtime for live catalog state, authorization and writes. |
| What requires the app? | Keep subscriptions, owner liveness, UI generation checks, focus delivery, dialogs, platform calls and notices at the relevant boundary. |

## P9.2 Priorities and first proposed trial

1. Inspect Organization, Playlists, Recordings, VOD, Sports and Parental for ordered operations or independently maintained business state. Cross-reference the Phase 8 experiments and open PRs before proposing changes.
2. Trace SharedStore and its readers across main and secondary windows. For each suspected copy, demonstrate whether two writers can diverge. Keep intentional projections such as theme or settings revision signals.
3. Check Guide and Search for portable selection decisions. Use Chrome, Panels and PlayerWindows as controls for behavior that depends on a particular window. Record why each retained responsibility stays.

**First candidate · restore Favorites to provider order.** This is the existing Phase 8 follow-up, distinct from global playlist sorting. In `stores/organization.rs:975–989` the app captures ordered keys, awaits provider order and saves the scoped result. Compare this with one runtime operation beside `iptv-runtime/src/operations.rs:595–617`. Preserve selection at intent time, validation at the write and the relative positions of hidden entries and other playlists. Keep saving state, generation checks and notices in the store.

Hold the lookup, change the active playlist, then release it. Verify that the replacement remains untouched. Also test successful reset and lookup failure with no write. Replay a change to provider ordering and count app production edits. As a control, change the failure notice only. Reject a move that drops validation, adds a second state owner or requires the runtime to know the editor lifecycle.

---

## P9.3 Follow-up queue · 15 December

| Wave | Scope and owner | Evidence and next step |
|---|---|---|
| 1 · Confirmed defects | p1C · Guide long press. decision_check_review · M3U replay timestamps. native_967 · Sports local day bounds. | Separate fixes in progress. Reproduce the shifted airing, timestamps across both offset changes, and skipped or repeated midnight. Keep deterministic regressions in the first commit and preserve normal-time controls. |
| 2 · Verify risks | p1B · independent Search windows. p1C · row reuse after the Guide fix. p1D · picker, multiview tile and play bar targets. p19 · reminder expiry during lookup and recording clock reads. | Queued behind existing assignments. Force the suspected interleaving and compare with a control. Coordinate Search with Phase 8 item 05. Report evidence before changing production behavior. |
| 3 · Ownership trials | p15 · Favorites provider order, shared with Phase 8 Wave 3. p18 · redundant account-limit write. | Characterize identity replacement, hidden slots and skipped writes before combining operations. Verify runtime publishes the limit before delivery and UI readers remain reactive before deleting the extra write. |

Use the Phase 9 evidence directory above. See `registry.md`, `temporal.md`, `gesture.md`, the two DST fix status files and `queue/`. Refresh against current master before implementation. Keep the two user-deferred discrepancies and #955 outside the queue.

---

# Phase 10 — Platform boundaries and dependency inversion

**Six source reports complete at `7dc0c3f4f`, the Phase 9 baseline.** Keep concrete platform adapters at the host boundary. The runtime owns the operations it requests through those ports. Portable code consumes values and can run without NSH or native SDKs. The source audit does not establish native-device behavior.

| Reviewer | Scope |
|---|---|
| p15 | Input, remote, keyboard, permission prompts and settings fallbacks |
| p16 | Feature availability and the Sports preference precedence matrix in P10.2 |
| p18 | Player, video, cast, PiP, multiview and native callback identity |
| p19 | Recording scheduling, alarms, wake and standby |
| p1D | Notifications and background work outside recording |
| Native registry reviewer | Platform conditionals, architecture exceptions, ports, callbacks and uncovered adapters |

Reports go under `target/operation-audit/structural-ecc593e6c/phase10-7dc0c3f4f/` in the coordinator worktree. Link each policy to its Phase 9 caller and count it once. Separate source inspection, executed tests and missing device coverage. Choose trials after reconciliation.

### Joint shortlist from Phases 9 and 10

| Priority | Finding and impact | Evidence and next decision |
|---|---|---|
| 1 | A hold can target different content after the view changes. | The Guide rollover reproduced on Linux. In a headless multiview probe, removing a tile during a hold enlarged channel 30 instead of the pressed channel 20. The stable control enlarged 20. Preserve content identity or cancel on replacement. Verify on touch hardware. |
| 1 | A delayed Favorites result can change a replacement playlist’s saved order. | Runtime reproduction only. See the Wave 3 hold above. Check the normal deletion and recreation route before claiming a UI defect. |
| 1 | Advance reminders can outlive eligibility. | The controlled app probe requested a notification at and after expiry following a held lookup. Fresh lookups suppressed it. A delayed rejection also produced an expired fallback toast. Recheck time just before each delivery and fallback. No physical OS banner was observed. See `phase9-7dc0c3f4f/queue/p16.status`. |
| 2 | Sports Settings may display a different default from effective feature availability. | Five mismatches reproduced in 24 cases. See P10.2 for the approved behavior. Keep browsing support separate from notification permission. |
| 3 | The account-limit event repeats a runtime write. Backup has two Settings offer calculations. | The two-window account-limit comparison produced identical UI outcomes with and without the repeated write. Preserve the reactive signal. For Backup, keep pending restore and startup recovery separate from picker availability. |

Leave generic platform extraction on hold. Keep remote binding with Phase 8 item 13. Collect device evidence before changing PiP availability, standby or native callback handling.

## P10.1 Trace platform-dependent decisions

| Responsibility | Owner and example |
|---|---|
| Detect facts and perform native effects | Host adapters in `iptv-app/src/host/` and existing native hosts report connected input, invoke OS settings, schedule background work and deliver native events. |
| Describe portable facts | `iptv-core/src/capabilities.rs` defines Host, Platform and input values. Capability never grants content access. |
| Decide which action to display | `iptv-presentation/src/capabilities.rs:47–61` interprets connected input. The app observes changes and renders the result. |
| Decide whether an operation can proceed | Runtime owns current settings, resource admission and authorization. Existing `iptv-runtime/src/ports.rs:24` accepts host implementations for platform services. |
| Own window and surface lifetime | The app binds signals, routes events and preserves player surfaces across layout changes. Native adapters own OS resource cleanup. |

Inventory platform conditionals, host-facade queries, runtime ports and native callbacks. Include checks hidden behind helpers. For each path, record the fact source, policy owner, consumers, native effect, fallback, lifetime and existing fake or device coverage. Trace at least one unavailable capability and one capability change during use. Compare Android TV and handheld, desktop, iPad and browser TV where applicable. Record untested platforms explicitly.

Start with feature availability, recording scheduling and standby, then notification delivery and player capabilities. Use `iptv-app/tests/app/architecture/host.rs:137–156` to baseline platform configuration outside the host modules. Review existing exceptions individually. Avoid a generic platform service, a new callback for each fact or a new platform crate without measured reuse and simpler dependencies.

## P10.2 First proposed trial · Sports availability

**Decision approved 15 December 2026.** Settings displays the effective value used by navigation. Hide the switch on unsupported hosts. On a supported host the first tap persists the inverse of the displayed value. Verify inherited On → explicit Off even when the catalog default is false. All open windows must update immediately and the value must survive restart. p16 owns the fix and p15 reviews independently. Reuse the 24-case matrix and event probes. Notification permission and the separate kickoff question remain unchanged.

At `beaa97158`, `iptv-app/src/host.rs:44–59` combines host support, a stored preference, a build default and an environment override. Consumers include `root/sports.rs:364–386,777` and `wiring/runtime_events/sports_reminders.rs`. This is separate from the deferred reminder-at-kickoff question.

- Keep platform detection, terminal mode and environment access in the host. Pass the resulting support and default values to the policy owner. Preserve when those facts are sampled.
- Evaluate a single effective enablement decision in runtime or settings. Unsupported hosts stay disabled. An explicit preference wins over the default on supported hosts. Keep the distinction between an unset preference and explicit false.
- Keep visual placement in presentation, reactive updates and notification navigation in the app, and OS delivery in the adapter.

Test supported and unsupported hosts with unset, true and false preferences and both defaults. Verify an already-open window and a pending notification respond correctly to a settings change. Replay a preference-precedence change using a fake host. It should require no native adapter or UI consumer edits. As a control, an OS settings fallback change should stay in the adapter. Hold if the design merely relocates the existing single implementation, caches stale capabilities or introduces extra lookups.

## Joint delivery and acceptance

Compare both read-only inventories at `7dc0c3f4f`. Use a shared ledger keyed by decision and owner, linking Phase 8 rows and PRs. When a store reads platform facts, Phase 9 traces the caller and Phase 10 traces the provider. Count the resulting finding once. Leave the two deferred discrepancies and #955 outside this work.

Publish separate store and platform inventories plus one ranked shortlist. Prioritize demonstrated divergence, repeated protocols and changes that currently cross unrelated layers. Require source evidence and an example that would break an overly broad consolidation. Review the shortlist before dispatching implementation. The proposed trials above are starting hypotheses.

For each approved trial, compare the same synthetic scenarios before and after. Measure independent policy implementations, writable copies, ordered caller steps, app and host files edited by the replay, tests runnable without NSH, new wiring and category 1–3 edges across the full feature. Record costs as well as removals. Adopt only with preserved behavior, no new harmful coupling and a demonstrated reduction in caller obligations, state duplication or change propagation. Apply the existing characterization, review, wasm, architecture, catalog, CI and applicable device gates. Protect adopted boundaries with focused regression tests and targeted architecture checks.

**UI replacement check.** For each trial, identify what a second UI would need to implement. A new UI should be able to call the same business operation and exercise its portable tests. Document remaining toolkit-specific adapters and effects. This check does not require building a TSX UI.

---

# Phase 11 — Host separation and portability

**Wave 1 complete · 15 December.** Five reviewers acknowledged the same source snapshot, `68c872770`. The subsequent #1010 merge changed parental files only. Recheck each proposed extraction on integrated master. The Phase 10 inventory located platform decisions. Phase 11 asks which concrete dependencies would prevent a second frontend from using the same services.

Keep the app responsible for assembling runtime ports, NSH event registration, window lifetime and effect delivery. Host adapters detect capabilities and execute OS operations. Runtime owns business operations and their required interfaces. Core and presentation can consume portable values without NSH or platform APIs. Never introduce a runtime dependency on a concrete host implementation.

## P11.1 Dependency audit

| Reviewer | Scope | Deliverable |
|---|---|---|
| Native registry reviewer | `host.rs` and `host/**`, including conditional imports, helpers and callbacks | Module and dependency ledger, exceptions and coverage gaps |
| p16 | Sports availability, Settings, input, notifications and permission fallbacks | Separate platform facts from decisions. Link Phase 10 discrepancies and identify duplication. |
| p1F | Native and browser clocks, time zones and consumers | Identify the minimum adapter contract, time sampling points and portable tests. |
| p1G | Player, cast, PiP, recording schedules, wake and standby | Trace lifetime, callback and cleanup responsibilities that depend on a window or device. |
| p1H | Runtime port construction, files, backup and browser persistence | Distinguish toolkit-dependent picker interactions from reusable storage and execution adapters. |

Record the caller, source line, dependency direction, lifetime, fallback, test coverage and second-frontend requirement for each candidate. Grade it retain, trial or hold. Reconcile overlaps by owner rather than adding the counts across reports. Evidence lives in the coordinator worktree under `target/operation-audit/structural-ecc593e6c/phase11-68c872770/` as `registry.md`, `registry.tsv` and the four pane reports.

## P11.2 Wave queue and release conditions

| Wave | State | Work and decision |
|---|---|---|
| 1 · Inventory | Complete | Five reports reconciled with Phase 10 and checked through #1009. |
| 2A · Sports availability | p16 implementing, p15 reviewing | Apply the approved effective switch rule in P10.2. Verify first activation, peer windows, persisted reload and overlapping writes. Count once across phases. |
| 2B · Backup Settings | p19 queued after Phase 8 item 09 | Trial `9f2c9b693` reduced two policy edits to one. Prepare a reviewed draft. Keep startup recovery distinct. Picker delay hooks saw no hits and Android focus remains unverified. |
| 3A · Desktop playlist snapshot | p1H preflight | Demonstrate a real second NSH-free consumer before extraction. Keep the dialog local. Review Wave 2 and DST results before production work. |
| 3B · Reminder feedback | p1F investigating | Assess a portable feedback rule. Preserve fresh activation checks and OS delivery. Exclude the deferred kickoff decision. |
| 3C · Recording callbacks | p1G investigating | Compare UI-first and cold-service registration. Require preserved callback order and lifetime. Count wiring savings separately. |
| 4 · Crate decision | p12 after 3A | Compare keeping the module, reusing an adapter and creating a crate. Require real reuse, fewer toolkit dependencies, no new cycle or caller protocol. |
| 5 · Enforcement | p12 with adopting owners after 4 | Add focused checks only for adopted boundaries. Retain portable, wasm, app, catalog, review, CI and applicable device checks. |

For the clock trial, replay the same synthetic instant through native and browser seams with fixed inputs. Check start, end and current offsets independently, including skipped and repeated midnight, both DST directions and ordinary dates. Preserve explicit UTC and epoch fields. Test a calendar-rule change without adapter edits and a host time-source replacement without UI policy edits. Measure affected production files, required caller steps, dependencies on NSH and app internals, new wiring and tests runnable without a UI. Separate correctness credit for the preceding DST fixes from any benefit of extraction.

## Active queue

### PR batching while macOS capacity is limited

For unpublished work, collect small, separately reviewable commits locally. Before opening a draft, identify one owner, one behavior or test objective, dependencies and a shared verification plan. Combine related work when it can be reviewed and reverted together. Keep urgent fixes independent when waiting for the batch would delay a correction. Audit reports stay local. Existing PRs keep their owners, approvals and required checks.

**Dispatched 15 December at `aef52bc7c`.** Plan for three production PRs and at most one test PR. Refresh against master at publication. Keep changes separately revertible within each batch.

| Batch | Owner | Release conditions |
|---|---|---|
| A · List gesture identity | p1C with p1D review | #1025 merged. Combine Recording, Playlist and Group fixes. Verify eviction, cancellation and exactly one dispatch after recovery. Publish first. |
| B · VOD recovery and source eligibility | p19 with p1B | #1023 merged. Combine 09 and 10 if shared controls and rollback hold. Prepare alongside A and stagger draft submission behind A. Hold 11 pending privacy, 09 and a demonstrated benefit. |
| C · Sports score privacy | p1B | Prepare locally. After #1024 and A land, transplant onto actual master, reconcile Search helpers and regenerate inventories. Include interaction docs and replay controls. |
| D · Settings policy regression coverage | p1F with p16 | Local only until #1035 disposition and scope review. Use the narrow PIN ownership check. Include playlist ordering only if the coverage belongs together. Leave unrelated tests local. |

Update #1020 and #1027 on their own branches. Keep both #1027 corrections in one push. No standalone PR for reports or speculative cleanup. Separate coordinator approval applies before Ready and before merge on each exact head.

Prioritize completed fixes and dependency releases when scheduling Ready runs. Complete local review and tests before pushing corrections together. Reuse the tested draft commit for Ready when possible. Retry only the affected jobs after confirming an infrastructure failure. Preserve independent reviews, device evidence, full CI and separate approvals. Track macOS queue time and repeated runs per change when assessing whether batching helped.

### Earlier queue snapshot

[Phase 12 assignments and release conditions](#phase-12--architecture-consolidation-and-enforcement) follow the historical snapshot.

Snapshot on 15 December after #1009 merged. The list distinguishes in-flight changes from queued experiments. The user waived AgY and Grok reviews for this campaign. Grok reached its quota. Keep both independent native reviews and record waivers separately from completed reviews. All other existing review, approval and CI gates remain in effect.

At draft publication, the author hands the PR to one designated subagent using `fix-pr`. Record the PR, exact head, checkout, test evidence, outstanding checks and next assignment under `target/operation-audit/structural-ecc593e6c/handoffs/`. The author retains responsibility until the subagent acknowledges ownership. The subagent then owns follow-up edits, review comments, CI and merge. The author continues independent work in a separate checkout. Ready and merge each require coordinator approval for the current head. A changed head requires fresh verification and approval.

| Work | Current action | Dependency or hold |
|---|---|---|
| Phase 7 · input and Sports | #1012 and #1013 Ready. Physical device checks remain open. p15 found 337 forwarders on both measured revisions. | After #1013, p1B integrates score privacy (4 and 9), then p15 handles classification and p18 repeats lifecycle probes (42 and 45). |
| Phase 8 · Wave 1 | #1008, #1009 and #1010 merged. #1011 Ready. Device sync 07 (#1017), Search 05 (#1018) and Guide 04 (#1019) in draft. | Check combined behavior on current master before each merge. |
| Phase 8 · Wave 2 | p19 has a local VOD 08 candidate under review. p1D checked overlap for 12. p17 finished preflight for 13. | 08 before 09 and 10. 09 and privacy before 11. Input ownership before 13. |
| Phase 8 · Wave 3 | p17 trials the Saved Sports notification lookup. Sports Search passed local comparison and awaits peer review completion. | Coordinate with #1018 and #1021. Favorites remains on hold. |
| Phase 9 · correctness | #1014 and #1015 Ready. Sports clock #1016, reminder expiry #1020 and Search debounce #1021 published. | p1C takes channel list gestures. p1D has a local multiview fix awaiting peer review. Preserve capacity policy. |
| Phase 9 · verification | p18 trials removal of a duplicate account-limit write. | Favorites runtime reproduction stands. The two-window UI investigation stopped without a result. |
| Phase 10 · follow-up | p16 reproduced five Sports Settings display mismatches across 24 cases. p19 compared the two Backup Settings offers. | Verify the approved effective value, first toggle and window updates. Keep Backup startup recovery distinct. |
| Phase 11 · portability | The reconciled registry found 48 direct NSH references in 16 of 56 production Rust files. | Prefer one desktop reader pilot after the policy decision. Keep a crate split conditional. |

---

# Phase 12 — Architecture consolidation and enforcement

**Queued 15 December 2026.** Prepare the audit alongside integration. Each agent finishes its existing assignment or hands off its draft before starting. The coordinator records a shared master SHA after Phase 7–11 changes have merged or received an explicit disposition. Record outstanding device evidence separately. Until then, label comparisons provisional.

| Wave | Work | Owner | Evidence or release condition |
|---|---|---|---|
| 12.1 | Reassess the original 51 critical groups | p1G | Reuse the 51 verdicts and your comparability checklist. Map original sites to current owners and preserve all 51 IDs. |
| 12.2 | New structural coupling | p15 | Scan for new groups beyond the original 51. Include relative and imported calls. Separate rendering reads from decisions. |
| 12.2 | Layer violations | p16 | Trace misplaced policy across app, Host, runtime and presentation. Verify the actual owner and cost. |
| 12.3 | Duplicated business decisions | p17 | Group remaining duplicate predicates by business rule. Preserve intentional checks at acceptance. |
| 12.3 | Implicit protocols | p18 | Identify remaining ordered caller duties and missing lifecycle steps. Distinguish intentional differences. |
| 12.4 | UI independence | p19 | Map which workflow decisions can be tested without NSH. Supply reproducible examples and denominator. |
| 12.4 | Portability | p1H | Identify proven second consumers and platform dependencies. Reuse the desktop reader trial and measure wiring costs. |
| 12.4B | [UI-independent decisions](#p124b-ui-independent-business-decisions) | See assignments below | Verify 20 partial groups and preserve UI coverage. |
| 12.5 | Architecture regression checks | p1F | Lead native checks design. Map proven violations to existing tests and propose narrow limits with positive and negative controls. Wait for ranked findings before implementation. |
| 12.6 | Forwarders | p1B | Identify removable forwarders with no decision, lifetime or boundary role. Count name churn separately. |
| 12.6 | Redundant abstractions | p1C | Find unused or duplicative abstractions. Check platform, feature and test paths before recommending removal. |
| 12.6 | Redundant wiring | p1D | Trace redundant wiring and optional binds. Preserve callback order, identity and ownership. |
| 12.7 | Final assessment | p12 | Reconcile reports, repeat measurements after accepted changes and update the architecture journey with SHAs, outcomes, tradeoffs and residual risks. |

**Measurement.** Compare the original cohort at `ecc593e6c`, the `7dc0c3f4f` checkpoint and the integrated revision using the same scanner and scope. Preserve eliminated, reduced, unchanged and worse verdicts and report new groups separately. For each finding cite source locations and callers, the owner and a matched change or observable defect. Count duplicate decisions, ordered caller steps, production files touched by the same policy change and decisions tested without NSH. Separate confirmed production defects, reproduced flakes and inspection risks. Deduplicate across phases.

**Release conditions.** Place individual reports in `target/operation-audit/structural-ecc593e6c/phase12/`. Waves 12.1–12.4 feed one ranked list. Prepare 12.5 and 12.6 in parallel, then authorize only changes supported by the list. Coordinate overlapping files and reuse Phase 11 checks. Preserve characterization, the 11-category stability review, independent reviews, CI and exact-head approvals. Recheck adopted limits against the final revision.

## P12.4B UI-independent business decisions

**Queued 15 December 2026.** At `ae408fa7a`, inspection of the original 51 groups found 7 with direct test evidence, 20 partial, 8 window-bound and 16 carrying facts or commands. The 35 decision or protocol groups overlap. Keep the same IDs for comparison. A named test found in source and a test executed on the measured revision are separate evidence.

Start with A. Prepare B and C independently while existing PRs integrate. A covers missing policy tests, B covers identity and lifecycle, and C protects UI behavior. The table assigns investigation and test ownership. Existing PR owners keep their branches.

| Wave | Original IDs | Owner | Decision | Verification |
|---|---|---|---|---|
| A | 4, 9 | p1B | Score privacy | Reuse the privacy candidate. Check live, replay, kickoff and history masks against actual surfaces. |
| A | 18 | p18 | Reminder expiry | Coordinate with #1020. Test the deadline at lookup, delivery and rejection. Preserve actual OS delivery checks. |
| A | 32 | p16 | Playlist ordering | Verify Manual, Name, Added and the default through runtime settings. Keep the menu adapter test. Check #1035 overlap. |
| A | 46 | p19 | Recording capability | Compare worker availability across entry points. Separate capability, authorization and writer admission. |
| A | 51 | p15 | Playback classification | Reuse rank 3. Check live, replay, recording, VOD and no-channel strip transitions separately. |
| B | 5 | p1D | Sports option identity | Check replacement during admission and preserve active publication checks. |
| B | 10, 11 | p1C | Channel and list identity | Compare single and combined targets, list changes and external playback. Retain current-window lookup. |
| B | 16, 47 | p17 | Prior live selection | Verify stable identity, replacement and retry independently of window capture. |
| B | 17 | p1C | Menu scope | Check combined and single list actions against the selected identity. |
| B | 34 | p19 | Recording description | Distinguish snapshot capture from stale-airing rejection at the writer. |
| B | 42, 45 | p18 | Sports recovery | Reuse lifecycle probes. Separate release and cancellation decisions from owner checks and handoff. |
| C | 12 | p1F | Channel number delivery | Retain panel ownership tests. Verify digit timing independently. |
| C | 20, 22, 29 | p1G | Input precedence | Map hold and release, overlay precedence and Back to existing UI controls. |
| C | 27 | p1H | Multiview routing | Keep modality separate from tile identity. Link #1022 and distinguish headless from physical evidence. |

**Test the rule and its delivery.** Exercise the actual owner with synthetic inputs without starting NSH. Retain a separate integration check for input collection, window identity and visible effects. If only a test is missing, add it at the existing owner. If a decision depends on the live window, document that requirement. Avoid copying policy into a test or extracting a helper solely to change the count.

Record the SHA, source, named test, command, result and gaps in `target/operation-audit/structural-ecc593e6c/phase12/independence/`. Distinguish a missing test, a misplaced rule, an intentional UI boundary and a reproduced defect. Start with a local test-only trial for row 32. Rank remaining changes before implementation. Keep the existing PR and stability gates.

**Broader coverage.** p12 compared the original group links with all 21 questions and 50 families in `independence/scope.tsv`. Nine questions have no direct Q tag in the cohort (Q1, Q5, Q10, Q11, Q13, Q15, Q16, Q20, Q21). Five families have neither a direct W tag nor a question in §6.1 (W09, W13, W38, W43, W48). Missing tags are leads, not evidence of missing tests. Check existing fixes and Phase 6 local reviews first. Start with session identity (Q5), grant checks at the writer (Q11) and shutdown ordering (Q20–21). Prioritize uncovered rules with a linked defect, repeated callers or a costly policy change. Track new findings separately. Report distinct eligible rules exercised without NSH over eligible rules identified, plus retained integration controls, caught mutations, caller steps and files changed. Establish eligibility before setting a target. Repeat on the shared integrated SHA. Keep the two deferred product questions and #955 outside scope.

---

# Phase 13 — TSX migration readiness

**Skipped by user decision, 15 December 2026.** Preserve the earlier Stage A evidence for reference. All assignments below are historical or proposed. No further TSX work is queued.

**Decision to inform.** Can a TSX screen in the existing NSH window make a UI change cheaper while preserving Rust ownership of policy, storage, playback and native lifetimes? Compare the current Rust view with a TSX view using the same operations. Keep the existing renderer available throughout evaluation.

**Original Stage A brief, superseded.** Existing PR and physical testing assignments keep priority. Use master `b7042f2f301c07e01fead4e5e05ceb6cc67cb07f` and NSH `24aaed6cad66d4456cbaae5145694dd9c1aafae0` for a common snapshot. Report pending changes separately and refresh affected paths before a pilot. Work locally without new PRs, hosted CI, device use or production edits.

## Stage A — Evidence and contract

| Wave | Owner | Work | Deliverable |
|---|---|---|---|
| 13.1 | p1F | Prior experiments | Compare pilot/tsx-root, the three Sports TSX branches, phone spike and the documented desktop Recordings pilot. Pin commits and distinguish executed evidence, source-only claims, reusable contracts and obsolete integration. |
| 13.2 | p1G | UI inventory | Classify every tracked Rust source under crates/iptv-app/src as retain, migrate, adapt or retire candidate. Supply inventory.tsv keyed by path with area, reason, mixed responsibilities and test-only flag. Reconcile totals and list shell entry points outside that tree separately. |
| 13.3 | p1H | NSH dependency audit | Map imports, reactive ownership, focus, virtualized lists, native surfaces, packaging and alternate targets. Supply dependencies.tsv keyed by path. Distinguish incidental references, reusable NSH primitives and real blockers. Rank blockers by affected screens and verification cost. |
| 13.4 | p15 | Rust to TSX contract | Specify typed screen state, stable target identity, commands, errors and update ordering for Recordings, Settings and Guide. Trace actual Rust owners and TSX needs. Consolidate with p16 and p19 after their reports. |
| 13.4 | p16 | Lifetime and input review | Review subscription ownership, disposal, late replies, focus, multi-window behavior, accessibility and input delivery in the proposed contract. Trace Settings and Guide. Flag requirements to p15. |
| 13.4 | p19 | Recordings contract check | Trace Recordings through the existing Rust owners and compare to the earlier pilot. Check stale selection, PIN, Cancel versus Stop, pending and late replies. Supply contract examples and missing evidence to p15. No pilot implementation. |

Store reports as `p<owner>.md` under `target/operation-audit/structural-ecc593e6c/phase13-b7042f2f3/stage-a/` in the coordinator checkout. Include source locations, commands, observed results and unknowns. Use the recording walkthrough in [Architecture](../architecture.md#keeping-a-choice-across-a-delay) and Phase 12.4B evidence. Count screens separately from source files. Keep generated bindings, handwritten bridge code and native packaging work separate in the effort estimate.

**Stage A exit.** p12 reconciles the inventories by path, reviews the contract with the owners and produces a proceed, narrow or hold recommendation. Identify how a real action reaches Rust, how an independent update returns, and how both stop after disposal. Record the largest unresolved blocker, baseline measurements needed and the smallest reversible pilot. The earlier 35–63 engineer-week estimate remains uncalibrated.

## Stages B–D — Proposed, awaiting review

| Stage | Wave | Proposed owner | Test or decision |
|---|---|---|---|
| B | 13.5 | p19 | Recordings first. Verify the selected job, delayed confirmation, worker claim, independent updates and stale responses through both renderers. |
| B | 13.6 | p18 | Settings. Exercise inherited defaults, first activation, rollback, multiple windows and restart. |
| B | 13.7 | p17 | Guide. Exercise rapid navigation, cell reuse during gestures, clock boundaries, focus recovery and scroll performance. |
| C | 13.8 | p1B, p1C | Compare desktop, physical Android TV and tablet. Record packaging, accessibility, remote and touch behavior, surface lifetime and gaps for other supported targets. |
| C | 13.9 | p1D | Compare matched edits, iteration time, handwritten bridge maintenance, startup, memory, frame times and input latency. Estimate one-time work separately from per-screen effort. |
| D | 13.10 | p12 | Decide whether to expand, retain selected screens or stop. Document tradeoffs, actual effort, unsupported targets and rollback. |

Before Stage B, agree on performance budgets from a measured Rust baseline and review the contract. Require a shared policy edit to change both views without TSX policy edits, and a TSX layout change to leave Rust untouched. Preserve the native video surface, supported input and accessibility behavior, applicable regression coverage and the ability to remove the experimental entry. Measure under matched fixtures and devices. Hold expansion if evidence is incomplete or the bridge introduces a second authority.

---

# Phase 14 — Test infrastructure hardening

**Started 15 December 2026.** Keep correct behavior passing under valid changes in order, and make broken behavior fail for the intended reason. The [stability guide](../test-stability.md) and [audit method](../test-stability-audit.md) define the evidence required.

## Combined verification checkpoint · 15 December 2026

The 344 cases split into 92 controlled timing observations, 85 false-pass
findings, 74 scoped clearances, 13 previously addressed cases and 80 blockers.
Revisiting those 80 yielded 26 direct observations, 17 conditional findings
and 37 remaining blockers. A controlled delay does not establish a natural
failure rate. The original assignments below are historical.

| Local stack | Result | Remaining evidence |
|---|---|---|
| Native tree `4e2e4b026` on `b9350c94c` | Eight focused and seven neighboring SQLite tests passed. Fault controls detected omitted replies, stale logs and the wrong worker count. | Verify on the final branch and supported platforms. |
| App `c1c2d49b2` including the corrected #1041 candidate | Four runtime boundary and 112 architecture and catalog checks passed. All 36 seeded cases passed with 2,065 completed positive delays. | Recheck VOD and the architecture suites after integrating #1037 and #1041. A debugger stop needed manual release and earns no positive credit. |

These trials used local builds. Compare equivalent first-attempt CI windows
after integration and separate runner availability from test outcomes.

## Starting point

The reconciled source inventory covered 6,813 cases. Follow-up covers 315 initial risks plus 29 from the last 324 reviews. At kickoff the owner ledgers recorded 36 flaky cases under controlled conditions, 60 false passes, 19 cleared, 11 already addressed and 218 open. The 152 owner and group combinations are provisional. A helper can affect several cases, and similar symptoms may have different causes. Distinguish direct failures from helper probes and inferred exposure. These counts measure neither CI frequency nor unique production bugs.

Preserve the original 251 follow-ups as a fixed cohort within those 344. A probe still needing a platform, test hook or observable acknowledgement remains open with a named owner and next check. Reconcile the changing ledgers by pinned path, line and test before comparing totals.

## Owners and sequence

| Stage | Owners | First deliverable | State |
|---|---|---|---|
| 14.1 | p12, p17 | Reconcile shared causes, affected callers and strength of evidence. Rank by consequence, reproducibility and reach. | Started |
| 14.2 | p1D, p1C | Trace repeatable waits, request-specific completion and stale UI observations. Pilot an existing operation with multiple callers. | Local pilot dispatched |
| 14.3 | p15 (p18 design) | Align seeded fixture and store clocks. Replay rollback, expiry and rollover while asynchronous work is held. | Local pilot dispatched |
| 14.4 | p1G, p16 | Prove worker entry, completion for the right request, cancellation and shutdown. | Local pilot dispatched |
| 14.5 | p1H, p1F | Verify socket ownership, log isolation, process teardown and platform prerequisites. | Local pilot dispatched |
| 14.6 | p1B, p19 | Inject a late or missing result and verify the real caller rejects it. Pair it with a correct result. | Local pilot dispatched |
| 14.7 | p17, p12 | Design the report-only [new-test assessment](https://github.com/teng-lin/patina-iptv/issues/1039) using existing Linux checks. Flag empty selections and missed boundaries. | Local pilot dispatched |
| 14.8 | p1M, p1N, p1P | Repeat the probes against integrated master and compare CI outcomes over equivalent windows. | Preparation dispatched. Final replay after integration. |

Current PRs and deeper investigations retain priority. Reuse their evidence. The app and native stability batches remain the two publication paths. Keep their existing scope and exact-head review gates. This phase opens no additional PR at kickoff.

## Local pilot wave · 15 December 2026

The first 344-case review recorded 92 timing-sensitive cases, 85 false passes, 74 scoped clearances, 13 already addressed and 80 blocked. One affected caller is one row. Controlled scheduling, historical executables, helper tests and platform observations provide different levels of evidence. Preserve the snapshot while investigating the 80 blockers.

| Owner | First assignment | Follow-up | Blockers |
|---|---|---|---:|
| p1D | Guide timer generation and deadline, 3834 and 3838/44/46/47 | SQLite contention witness 3912 | 0 |
| p1C | Successful single-window PIN wait on isolated #1041 base | Retain caller-specific identity checks and review p1B results | 8 |
| p15 | SQLite backup clock 2228 from p18 design | Verify 279 coverage, TV control boundary | 7 |
| p16 | Recording startup 5694 with a recovery-specific witness | Distinguish refresh failure and same-run retry | 12 |
| p1G | Worker count 5988 with three-worker mutation | Eight handler retirement cases with real overlap control | 15 |
| p1H | Retain refused socket ownership 6576 and 6589 | Request-specific log attribution 6414 | 5 |
| p1F | Deadline process readiness and cleanup | Native platform evidence | 12 |
| p19 | Verify 738 on current media harness where available | Callback observation 1730 | 6 |
| p1B | Replacement-window delivery 3859 and 3860 | VOD, casting and playlist observations | 15 |
| p17 | #1039 selection and hit attribution, six synthetic controls | Group common causes with p12 | 0 |
| **Total** | | | **80** |

Independent review starts alongside the pilots. p1M checks evidence and duplicate counting. p1N maps blockers to existing artifacts and missing platform observations. p1P prepares independent classifier controls. Remeasure on integrated master before claiming improvement.

Keep #1040 and #1041 frozen. This wave authorizes isolated test and reporting prototypes only. Stage app relinks in the order p1D, p1C, p1B. p1G coordinates shared runtime verification with p16. Keep a single owner per case and route evidence to that owner. Record adopt, hold or discard after independent review. See the coordinator's local `phase14/wave1/queue.md` and `phase14/wave1/blockers-80.tsv`.

## Pilot decision and measurements

Start with a shared cause and a real caller. Extend the existing helper or remove a redundant protocol. Record a clean control, an adverse ordering with correct behavior, and a deliberate violation for weak assertions. Retain identity checks, deadlines and supported platform coverage. Reject changes that merely increase timeouts, conceal missing observations, require extra caller steps or rely on retries.

Measure affected callers per verified cause, repeated synchronization steps removed, matched reproductions, injected faults detected out of faults exercised, missed boundary hits, and open platform gaps. Compare confirmed flake recurrence per completed master validation, investigation time and runner minutes. Separate runner acquisition failures and report test selection changes. Promote a check to blocking only after reviewing false alarms and cost.

Local coordinator evidence under `target/operation-audit/structural-ecc593e6c/` includes `phase14/baseline.tsv`, owner reports in `phase14/`, and the fixed cohort in `phase12/test-stability-2a03c4c46/follow-up/risks/deep/`.

---

# 13. Recommended execution roadmap

| Phase | Status and next decision |
|---|---|
| 1 · Workflow audit | All 50 inventoried. Finish confirmed fixes, integration and native follow-ups under existing review and CI gates. |
| 2 · Consolidation | First grouping and priority order recorded in §6. Update when a probe changes the evidence. |
| 3 · Baseline | Complete on frozen master `a20580fae`. Recheck any base changes before adoption. |
| 4 · Playback eligibility | Matched trials complete. The revised §8 candidate removes three operation edges. Review cleared #974 at `c3a1ddf1b`. [Full CI passed](https://github.com/teng-lin/patina-iptv/actions/runs/49435552546). Physical receiver evidence remains open. |
| 5 · Recording | Closed at the first gate. Retain the existing operation. |
| 6 · Independent review | All 21 decisions reviewed at source level. Archive checks passed on both revisions. See §11 for priorities and remaining adoption gates. |
| 7 · Structural coupling audit | [Re-audited the original groups](2026-12-15-phase-12-campaign-assessment.md). Four eliminated, seven reduced, 40 unchanged. Re-run the cohort and check for new groups after integration. |
| 8 · Layer ownership | Both pilots and 06 merged. See the [active queue](#active-queue) and [residual experiments](#residual-layer-audit). Items 01 and 02 remain deferred. |
| 9 · Store responsibility audit | [Source audit complete](#phase-9--store-responsibility-audit). 36 handles accounted for. Three follow-up waves queued, with confirmed defects first. |
| 10 · Platform boundaries | [Six source reports complete](#phase-10--platform-boundaries-and-dependency-inversion). Joint shortlist recorded. Behavior checks and device coverage remain open. |
| 11 · Host separation | [Dependency audit complete](#phase-11--host-separation-and-portability). Policy evaluation underway. Crate decision follows measured reuse. |
| 12 · Architecture consolidation | [Queued by owner](#phase-12--architecture-consolidation-and-enforcement). Prepare now and measure on integrated master. |
| 13 · TSX migration readiness | [Skipped](#phase-13--tsx-migration-readiness). Stage A evidence retained. |
| 14 · Test infrastructure hardening | [Started](#phase-14--test-infrastructure-hardening). Local pilots and blocker investigations dispatched. Independent review in preparation. |

---

# 14. What I would ask p12 to do next

Close Phase 8 (#1027, #1037) and Phase 9 (#1020, #1036) under the existing review and CI gates. Reconcile the Phase 14 findings before selecting shared infrastructure pilots. The PR routing notes below preserve the original review history.

### Continue execution

- Recheck affected workflows against integrated master and record any remaining coverage gaps.
- Continue fixing confirmed correctness defects.
- Continue reviewing related tests for instability.
- Continue integrating completed PRs in manageable batches.

### Improve evidence collection

For each relevant workflow, record:

- Business-rule owner.
- Original user intent.
- Asynchronous boundaries.
- Final authority.
- Independent policy implementations.
- Ordered caller obligations.
- Potential architectural improvement.
- Evidence supporting or contradicting that improvement.

### Audit timing and gesture identity across workflows

Apply these checks to existing and new workflows wherever time can change eligibility or the displayed target can move. Start with Guide recording menus, then review other Guide gestures, expiring Sports and replay actions, and refreshed lists. Record which checks apply and which remain untested.

| Check | How to exercise it | Evidence to capture |
|---|---|---|
| Temporal boundaries | Exercise the instant before, at and after a minute, hour, local midnight and program expiry. Include both the skipped and repeated local hour at daylight-saving transitions. | Record the time zone, offset, expected eligibility and actual action at each instant. Check for duplicate or missed actions. |
| Interaction identity | Hold a long press across scrolling, virtualized cell reuse or list refresh. Move, remove or replace the selected item during the gesture. | Record content identity at press, menu opening and dispatch. Verify the action applies to the intended item or cancels safely. A reused position must never redirect the action. |
| Deterministic clock initialization | Seed the relevant wall time and controlled app clock explicitly. Replay the same fixture and gesture from a normal start and from just before the boundary. Advance app time only for the intended transition. | Record starting instant, clock source, elapsed steps and seed. Use the same inputs before and after a fix. Worker-delay runs cover a separate risk. |

**First case · #1008.** Starting one second before the hour reproduced the missing Record now action at `recordings.rs:1197` on both `0ffea4f9a` and `f79b03950`. The stable channel header passed the same local probe. That change covers the recording workflow only.

**Confirmed headless Guide defect.** A stationary press spanning noon selected the next airing while the original was still live until 12:19. The same press completed before noon retained the correct target. The rollover failed on `28ba8d097` and `ad42364dc`. Nine neighboring scenarios passed under ordinary timing. No incorrect recording write or native-device reproduction has been demonstrated. Track the separate regression and fix with p1C. Evidence is in `target/operation-audit/structural-ecc593e6c/phase8-d530073ab/pilot-A-guide-gesture.md`. The wider audit of time boundaries, clock initialization and interaction identity is in progress.

Classify each result as a reproduced test flake, confirmed product defect, inspection-only risk or verified behavior. Link matched failing and passing runs for fixes and record missing device coverage. Follow [test stability](../test-stability.md) for controlled waits and boundary-delay evidence.

### Maintain a consolidated architectural backlog

Group observations into recurring concerns and identify which ones deserve experiments.

Do not begin a broad architectural migration during this phase.

### Preserve independent review

Continue requiring exact-commit reviews, deterministic regression evidence and integration verification.

### Open-PR findings to route (sent to p12, 14 December)

| PR | Must fix before merge | Should fix |
|---|---|---|
| #966 | `stores/vod.rs:1339` treats every `Err((_, None))` as "playlist replaced". A parental, progress or transient storage error on first open loses Retry | — |
| #961 | Combined startup aborts on the requested ticket. If that switch then fails, the guide is blank and `all_playlists` is already saved false | Check the four `Purpose::Switch` imports; stale description |
| #962 | Logic conflict with #955 (toggle inversion, renamed hook). Merge #962 first, then rebase #955 | Silent no-op for `epg.clear` / `update_now` |
| #955 | Phone handoff dies on any key (`vpn_version` double role); rebase onto #962 | Stuck "Checking link…"; short URL 404s; Blocked banner can't be used with a remote; reusable token over plain HTTP |
| #968 | — | A test through a real `submit_import` pipeline; fold `track_import_cancel` into `submit_import`; stale description |
| #965 | — | Two tests cannot fail on base, so label them as guards; stale description |
| #967 | — | Android `tracks` and mpv `format`/`size` are untagged (follow-up) |

---

# 15. My overall recommendation

**Verify the Guide and Sports candidates alongside the current consolidation.** The [Phase 8 plan](#phase-8--layer-ownership) gives each move an independent stop condition. The Settings grant fix merged in #969 at `e00be8885`. The playback trials reduced the number of consumers affected by a shared policy change while keeping the manual PiP explanation local. Preserve writer validation, rechecks after waits and platform-specific recovery.

For each proposed change, name the owner, count the decisions and steps a new caller must supply, and demonstrate the same behavior through a focused regression test. Keep the existing recording interface. Defer broad refactoring until a measured pilot demonstrates lower maintenance cost.

The review in §14 predates the Phase 2 consolidation. Use §6 for the current technical recommendations.
