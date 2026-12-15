# Test stability audit

## Phase 12 baseline, 15 December 2026

**Source review complete.** The initial inventory contained **6,722
candidate cases** at `2a03c4c46832953c16a3e5b6a12579ce44f5ddc6`.
After reconciliation, reviewers tracked 6,813 distinct source cases.
These include platform variants and entries outside runnable test suites.

The source scan identified 6,712 declarations across Rust, Python and Kotlin.
Two Rust macros in `crates/iptv-app/tests/app/sports_final_cutoffs.rs`
contributed ten more named scenarios. Generated tests, build flags, platform
filters and helper functions can change the runnable count. Reconcile the
inventory with each harness's test list on the relevant target. Record additions,
duplicates, exclusions and the reason for each adjustment.

| Owner | Initial scope | Candidates |
| --- | --- | ---: |
| p1G | Runtime, shutdown, worker and store ordering | 912 |
| p1H | Network, casting, tunnel, sync and providers | 611 |
| p15 | Sports, reminders and calendar boundaries | 328 |
| p16 | Native hosts, platform integration and emulators | 201 |
| p17 | Library, playlists, import, startup, refresh and search | 110 |
| p18 | Other Rust crates including core, presentation, SQLite and guide | 1,719 |
| p19 | Recording, playback, VOD, casting UI and mpv | 530 |
| p1B | Parental controls, Settings, PIN, backup and preferences | 148 |
| p1C | Shell, navigation, input, remaining app tests and helpers | 592 |
| p1D | Guide, channels, lists, favorites, multiview and player windows | 220 |
| p1F | CI, packaging, headless harness and architecture checks | 1,351 |
| **Total** | | **6,722** |

### What the review found

The first pass flagged 315 inspection risks and left 324 cases unassessed.
Reviewing those 324 found 295 with no issue in the inspected scope and
29 more risks. The **344 follow-up cases** are candidates for investigation.
The first pass also recorded six observed failures and three reproduced
flakes in separate verdicts. Keep those separate when calculating outcomes.

Two patterns stood out. Multiple Sports PIN scenarios depended on the same
reply ordering, so one synchronization repair covered several tests. Other
tests could stay green when an event arrived late or a required read failed.
Use [contrasting controls](test-stability.md#prove-the-assertion-can-fail)
to check both reliability and defect detection. A count of affected callers
cannot establish how often CI fails or how many independent repairs are needed.

## Classify each test

Follow [Assessing existing tests](test-stability.md#assessing-existing-tests).
The [11 categories](test-stability.md#recurring-flake-categories) describe
failure mechanisms. The verdict records the strength of the evidence and
where the problem belongs. A test can have several categories and one
current verdict.

| Verdict | Evidence required |
| --- | --- |
| `reproduced-flake` | A controlled change in timing or ordering exposes a test assumption while the product still satisfies its contract. Record the failing and passing conditions. |
| `false-pass` | The check accepts a demonstrated violation of its contract. Record where the violation was observed and whether the full scenario ran. |
| `observed-failure` | A log or local run shows a failure whose cause remains unresolved. |
| `inspection-risk` | Source review identifies a plausible failing sequence. Document the specific gap and the probe needed to reproduce it. |
| `product-defect` | Evidence shows the application violates the expected behavior. Keep the assertion and route the defect to the operation owner. |
| `infrastructure` | Runner, environment or tooling evidence accounts for the failure. If a runner never starts, record the job separately and leave unexecuted tests unassessed. |
| `no-issue-found` | Review traced the relevant helpers, trigger and assertions. State the scope and whether the test ran. A successful run alone is insufficient. |
| `unassessed` | Review is incomplete. This includes cases discovered only by a pattern match. |

For example, the [shutdown test on #1027](https://github.com/teng-lin/patina-iptv/pull/1027)
is a category 8 reproduced flake. Holding the worker between incrementing
the pending count and submitting the request reproduced the failure on the
base. Waiting for the worker's submission acknowledgement passed under
the same forced ordering. Track the repair revision and platform results
separately so a pending fix cannot erase the baseline finding.

## Follow-up evidence

Keep the original verdict. Track investigation progress and repair status
separately. In particular, distinguish these states in every summary.

| Follow-up state | Meaning | Next step |
| --- | --- | --- |
| Pending reconciliation | The owner has yet to record or reconcile a result. Probes may already have run. | Collect the evidence and match it to the exact case and revision. |
| Unresolved after investigation | A specific question remains open after review or a probe. | Record what was tried, what is still unknown, the next decisive check and its owner. |
| Cleared for the stated scope | Evidence rules out the suspected sequence under stated conditions. | Name the invariant or control that rules it out and any untested platforms. |

For example, a delayed window opening might escape an immediate absence
check. If the probe cannot show whether that window accepted the request,
the case remains unresolved. Observe admission on that specific window,
then release the delayed result and check ownership. A passing rerun, a
filter selecting zero tests or a delay with zero hits cannot settle it.

Label evidence as a **direct scenario**, **helper or assertion probe**, or
**inference from a shared path**. An isolated predicate accepting stale data
establishes a weakness in that predicate. To claim a scenario false pass,
show that the scenario can reach it and still finish successfully. Track
local repairs, merged revisions and platform verification separately.

## Record and reconcile evidence

Use one TSV row per case at the pinned revision. Keep the full test name,
including its module or class. For shared helper defects, name each affected
test and link to one common explanation.

```text
path	line	test	categories	verdict	evidence	trigger	recommendation	related_pr
```

- Record category numbers separated by commas. Explain why none apply
  when using `none`. Leave unknown categories unresolved until reviewed.
- Link to source lines, exact selectors, commands, logs and ordinary and
  forced outcomes. Record the OS, clock seed, delay settings and actual
  boundary hits where relevant. Keep synthetic data in all examples.
- Check the [master failure ledger](https://github.com/teng-lin/patina-iptv/issues/833)
  and existing PR evidence. A failure after a green PR warrants investigation.
  Verify that the same test actually ran on both revisions.
- Report discovered, individually reviewed, executed and unassessed counts
  separately. Count each test once in verdict totals. Category totals can
  overlap. Report unique shared causes alongside the number of affected tests.
- For each cohort, report reproduced flakes and false passes separately,
  split by evidence scope. Track how many deliberately broken controls the
  strengthened tests rejected out of those actually exercised. List pending
  and inconclusive cases separately so neither inflates the cleared count.
- Prioritize reproduced failures and shared helpers affecting multiple workflows.
  Route corrections to the existing owner, preserve matched evidence and
  group related fixes that share verification and rollback. Keep open risks
  visible until a probe settles them.

For trend comparisons, use equivalent windows of completed master Validation
runs. Report the fraction affected by confirmed flakes separately from named
test failures, product defects and runner acquisition failures. Deduplicate
retries by commit and disclose missing ledger entries or changes in test
selection. Preserve a separate count of recurring failures after a fix.
