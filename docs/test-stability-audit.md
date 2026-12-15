# Test stability audit

## Phase 12 baseline, 15 December 2026

**In progress.** All 11 owners acknowledged their assignments. The initial
inventory contains **6,722 candidate cases** at
`2a03c4c46832953c16a3e5b6a12579ce44f5ddc6`. This count describes discovery.
Individual verdicts and execution coverage are still pending.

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

## Classify each test

Follow [Assessing existing tests](test-stability.md#assessing-existing-tests).
The [11 categories](test-stability.md#recurring-flake-categories) describe
failure mechanisms. The verdict records the strength of the evidence and
where the problem belongs. A test can have several categories and one
current verdict.

| Verdict | Evidence required |
| --- | --- |
| `reproduced-flake` | A controlled change in timing or ordering exposes a test assumption while the product still satisfies its contract. Record the failing and passing conditions. |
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
- Prioritize reproduced failures and shared helpers affecting multiple workflows.
  Route corrections to the existing owner, preserve matched evidence and
  group related fixes that share verification and rollback. Keep open risks
  visible until a probe settles them.

For trend comparisons, use equivalent windows of completed master Validation
runs. Report the fraction affected by confirmed flakes separately from named
test failures, product defects and runner acquisition failures. Deduplicate
retries by commit and disclose missing ledger entries or changes in test
selection. Preserve a separate count of recurring failures after a fix.
