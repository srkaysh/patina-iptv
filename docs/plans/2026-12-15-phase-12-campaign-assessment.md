# Architecture campaign assessment after Phase 12

15 December 2026 · Patina IPTV · Engineering decision record

[Architecture](../architecture.md) · [Detailed plan](2026-12-14-workflow-coupling-detailed-plan.md) · [Stability audit](../test-stability-audit.md)

## Executive assessment

**Continue targeted consolidation and finish the stability work.** The strongest gains came where several callers had to agree about the same business rule, or an operation could outlive the selection that authorized it. We made those paths safer and showed that several policy changes now require fewer edits. The overall dependency graph changed modestly. The remaining evidence does not justify a broad rewrite or a TSX migration.

Three results support that judgment.

- **Correctness.** A Sports recording can retain the approved airing and playlist through a PIN prompt. The writer can reject stale work. Later fixes addressed list replacement during gestures and reminders expiring during an asynchronous lookup.
- **Cost of change.** In matched experiments, a Cast rule change went from seven predicate edits to one. Guide eligibility could change without editing app policy. An unrelated preview timing change stayed in the app.
- **Structural cost.** External root calls fell by 69, while internal root calls rose by six and owner parameters rose by 16. Some complexity moved. The clearest evidence of a gain is a responsibility that callers no longer have to discharge.

The figures below use different checkpoints. The automated scan includes the merge of #1020. The manual reviews predate several merges. Production incident rates, total engineering hours saved and a sustained decline in CI flakes remain unmeasured.

## Scope and delivery

| Phases | What we learned or changed |
|---|---|
| 1–2 | Mapped workflows and located the business decisions shared across entry points. |
| 3–4 | Established comparable measurements and replayed the same policy change before and after consolidation. |
| 5–6 | Checked recording ownership and retained the existing assembler where another abstraction had no demonstrated benefit. |
| 7 | Ranked cross-owner decisions and lateral calls. Tested Cast and Chrome injection against the cost of wiring, lifecycle and future changes. |
| 8 | Moved selected rules to presentation or runtime. Kept checks at the boundaries that can observe newer state. |
| 9 | Exercised expiry, list refresh, gesture identity and clock initialization. |
| 10–11 | Clarified which platform operations runtime requests and which resources the app and native host must own. |
| 12 | Reassessed critical callers, UI independence and enforcement gaps. Final manual comparison remains open. |

The initial audit covered **50 workflow families**. Of 129 numbered scenarios, 97 were verified and 32 had fix evidence. Among 29 additional probes, eight were verified, 20 had fix evidence and one had inspection evidence only. The resulting **52 cases with fix evidence** can overlap. A single defect can affect several cases, and subsequent discoveries fall outside this count.

## Did the most problematic coupling improve?

The review follows the original 51 groups at their original callers. A group qualifies for improvement when an obligation disappears or becomes smaller. A wrapper that leaves callers assembling the same inputs earns no credit.

| Review checkpoint | Eliminated | Reduced | Unchanged | Worse |
|---|---:|---:|---:|---:|
| First matched review, `7dc0c3f4f` | 4 | 7 | 40 | 0 |
| Provisional Phase 12 review, `f9e0ffce6` | 4 | 10 | 37 | 0 |

**Between 11 and 14 of 51 groups improved** under the conservative and provisional readings. The four eliminated groups were 2, 6, 13 and 23. The ten provisional reductions were 11, 15, 16, 22, 29, 34, 40, 42, 45 and 47. The judgment call concerns rows 22, 29 and 40, where two shared decisions changed what three original callers had to do.

The 14 groups contained 76 of the original 251 site entries. Some obligations survive within those groups. The 37 unchanged groups include legitimate dependencies and unresolved opportunities. A later review should rank them by demonstrated cost or defect history. Zero worse grades applies only to the original cohort. Newly introduced dependencies need a separate search.

## Structural comparison on integrated master

The scanner from `b9350c94c` ran against both source trees. The baseline `ecc593e6c` dates from Phase 7, so these deltas exclude earlier campaign gains.

| Measure | Baseline | Integrated | Change |
|---|---:|---:|---:|
| Boundary crossings | 1,519 | 1,494 | −25 |
| Root calls from outside root | 1,242 | 1,173 | −69 |
| Store and root operation edges | 1,876 | 1,858 | −18 |
| Root forwarders | 345 | 337 | −8 |
| Raw fact edges | 590 | 584 | −6 |
| Possible protocol pairs | 321 | 314 | −7 |
| Variant duplication edges | 43 | 41 | −2 |
| Root-to-root calls | 617 | 623 | +6 |
| Owner parameters | 1,035 | 1,051 | +16 |
| Public root functions | 590 | 598 | +8 |
| View references to runtime and settings | 86 | 86 | 0 |

The net drop of 25 crossings came from 44 removed and 19 added identities. Root calls classified as raw facts fell by 29. The scanner counted zero same-feature root calls, so its apparent lateral total needs manual confirmation. Possible protocols are search leads. These overlapping dimensions should never be added into a single score.

**Interpretation.** External root calls fell 5.6%, while total operation edges fell 1.0%. The graph got somewhat smaller. The extra internal calls, public functions and owner parameters warrant review when those paths change. A new operation earns its cost when callers can delegate a complete decision or command and an unrelated change stays local.

## What changed for developers and viewers?

| Example | Evidence | Limit or control |
|---|---|---|
| Sports recording [#953](https://github.com/teng-lin/patina-iptv/pull/953), [#960](https://github.com/teng-lin/patina-iptv/pull/960) | Preserve approved airing and original playlist across PIN and asynchronous work. | The structural counts for #953 stayed flat. Retain writer checks because state can change after approval. |
| Cast playback | Seven predicate edits fell to one in the matched rule replay. | An earlier busy guard was outside the trial. A later capability experiment increased the files touched from four to five by gathering the same inputs twice. |
| Guide [#1008](https://github.com/teng-lin/patina-iptv/pull/1008) | App policy files changed from one to zero. Two app tests and a portable test detected a changed rule. | A preview-only timing edit stayed local. |
| Sports schedule [#1009](https://github.com/teng-lin/patina-iptv/pull/1009) | One schedule handle supplied the row, cell and minute. Four runtime tests ran without NSH. | The result establishes fewer handle reads. Database savings were never measured. |
| Playlist identity and provider preference | Matched trials reduced app policy edits from two to zero and one to zero respectively. | These are trial results. Recheck each integrated implementation before treating the savings as permanent. |
| List gestures [#1036](https://github.com/teng-lin/patina-iptv/pull/1036) and reminder delivery [#1020](https://github.com/teng-lin/patina-iptv/pull/1020) | Addressed identity changes during interaction and expiry before delivery. Both merges are in the scanned tree. | The manual 51-group review predates both merges. |

## Layer ownership and UI independence

At `ae408fa7a`, the source review found seven groups with direct evidence of a named test independent of NSH, 20 with partial evidence, eight bound to a window and 16 carrying facts or commands. The 35 decision or protocol groups overlap. Seven of 35 describes evidence in this sample. It cannot establish an application-wide test coverage percentage or prove that the tests executed on integrated master.

Keep business decisions close to the state needed to make them. Runtime owns durable operations, current identity and admission at the writer. Presentation owns portable display and interaction rules. Reactive stores, window lifetimes, native player surfaces and platform callbacks stay with the app or host where their lifetimes are observable.

The Cast and Chrome experiments exposed two specific traps. A capability that assembles raw facts in multiple places duplicates the algorithm for collecting inputs. An optional bind after construction adds an ordering requirement and can silently drop a command. Delegate the complete decision to its owner and supply required dependencies at construction. Keep broader injection, a generic workflow framework, wholesale store relocation and a separate Host crate on hold.

## How to measure future changes

| Measure | Evidence required for a useful result |
|---|---|
| Decision ownership | Count independent implementations of the same rule. List intentional revalidation separately. |
| Caller obligations | Record facts assembled, commands issued in order and cancellation or cleanup steps before and after. |
| Change isolation | Replay the same policy edit on both designs. Count production files and consumers touched. Repeat with an unrelated local edit. |
| Identity and time | Exercise replacement, cancellation and just-before, exact and just-after expiry. Verify the intended write or the absence of a stale write. |
| UI independence | Count distinct eligible rules tested through the real owner without NSH. Retain a separate delivery test for each relevant UI boundary. |
| Test sensitivity | Demonstrate that a seeded defect fails and the corrected implementation passes under the same schedule. Verify exact case execution and relevant completed boundary hits. |
| Structural overhead | Compare edges, forwarders, parameters, wiring and lifecycle dependencies using one scanner. Explain increases at the changed callers. |
| Operational reliability | Track confirmed flaky failures per comparable first-run executions by platform. Report cancellations, runner shortages, retries and product failures separately. |

## Decisions and remaining work

1. **Finish Phase 14 integration.** Keep the app and native test changes consolidated. Verify known false passes with matched controls. Record missing platform evidence explicitly. The canceled #1040 post-merge run leaves a validation gap.
2. **Close Phase 12 on one revision.** Repeat the 51 original caller verdicts and the independent-rule review on the same integrated SHA. Search separately for newly introduced critical groups. Update the journey after reconciliation.
3. **Adopt the narrow local architecture preflight.** The original #1041 failure demonstrated that app checks alone could miss a runtime boundary violation. Require a named passing result from each of the runtime shell, app architecture and catalog suites. Keep the experimental coverage classifier local until hosted artifacts prove exact selection and completion.
4. **Target future work by evidence.** Prioritize a reproduced defect, repeated decision or measured cost of change. Defer broad cleanup and Phase 13 TSX implementation until a specific pilot demonstrates value.

## Reproduction and evidence

Run from a clean checkout at `b9350c94c` with both historical revisions available and a fresh output directory.

```sh
mkdir -p target
python3 tools/ci/coupling-report.py --head b9350c94c --base ecc593e6c \
  --scan-output target/phase12-comparison > target/phase12-comparison.md
```

The coordinator retained the following local evidence under `target/operation-audit/structural-ecc593e6c/`. These generated artifacts are outside version control.

- `phase12/measurement-b9350c94c/report.md` and `scan/` contain the fresh structural comparison.
- `phase12/integration-f9e0ffce6/p1G.md` records the 51 caller verdicts and sensitivity analysis.
- `phase12/p19.md` and `phase12/independence/` record the UI-independent evidence and its limitations.
- `phase14/integration/` records subsequent local stability work separately from merged outcomes.
