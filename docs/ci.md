# Validation tiers

[Validation](../.github/workflows/validation.yml) owns PR, master-push, nightly
and release-candidate checks. Reusable workflows have no independent PR/push
subscriptions, so each selected lane runs once. Selection and the aggregate use
[the same tested plan](../tools/ci/validation-plan.py).

| Validation | PR | Nightly | Release candidate (master while a release is pending) |
|---|---|---|---|
| Formatting, lint, dependency policy and CI helper tests | Relevant code/build changes; documentation-only changes run tier-contract tests | Full | Full |
| Linux unit/integration correctness and doctests | Full suite for application/Rust changes | Full | Full |
| iOS device/simulator adapters | Compile shared production Rust/iOS input changes with verified MPVKit | Compile | Compile |
| Production Linux credential broker | Credential/storage/build changes, isolated DBus and disposable keyring | Full | Full |
| Portable crates and the Tizen core (`iptv-web`) built for wasm | Once, on Linux | Once, on Linux | Once, on Linux |
| macOS/Windows | Clippy on all targets with warnings denied, native player tests, Windows chrome and application tests, production app build; ready PRs reaching macOS app paths also run the macOS application harnesses | Full host suites | Full host suites |
| Linux GTK PiP/context-loss and correlated first-render journeys | Ordinary host checks; no dependency on coverage | Full | Full |
| Reader/writer/analysis independence gates | Exact isolated gates on Linux | Exact gates on every host | Exact gates on every host |
| Android compile | Both ARM ABIs for production Rust/dependency/Android changes | Both ARM ABIs | Shipping package jobs compile both |
| Tablet/TV playback, lifecycle and remote-input smoke | UI/Android/runtime/player/input/network changes | Both forms | Both forms for candidate code |
| Installers and APK/AAB | Desktop installers for packaging scripts, resources and bundled runtime changes; one x86_64 debug APK for selected emulator smoke | Desktop preview formats; ARM compilation and emulator smoke | Unsigned release ARM APK/AAB and desktop installers, built once and retained |
| Coverage and floors | Manual **Coverage** workflow available | Full workspace | Full report for this candidate SHA |
| Fuzz | Affected targets, 30 seconds each; common dependency changes select all | All targets, 300 seconds each | All targets, 30 seconds each from the restored corpus (only nightly saves it) |
| Allocation and large EPG/catalog budgets | Storage/import/EPG and their parser, schedule and model dependencies; small functional regressions stay in Linux tests | Full release-mode fixture, including ignored million-program EPG case | Full release-mode fixture |

Other master pushes run the PR column for what changed since the last master
commit whose Validation passed, and nothing when a passing ready PR run already
tested the exact tree on top of it ([Master pushes](#master-pushes)). The nightly
run keeps the full suites on master between releases.
With the [reuse switch](#reusing-a-ready-prs-test-results-on-master) on, a
master candidate whose tree a passing ready PR run already tested can reuse
that run's Linux host, emulator smoke, stress and credential results.

Some PR changes have narrower plans ([Narrow PR plans](#narrow-pr-plans)): a
version bump runs Linux host checks and helpers, test-only Rust skips the
targets that never compile tests, and edits to the planner or the cargo check
runner run only the lanes that execute them.

Ordinary PR correctness tests still cover the whole Linux workspace. Only the
three allocation-measurement modules are deferred to the explicit stress lane;
functional streaming, import, encryption, cancellation and storage tests stay in
the ordinary suite. The stress lane uses the existing `memory` executable and
`--include-ignored` on PRs that touch storage, import, EPG, or their inputs.
Nightly validation runs the allocation tests and enforces the coverage floors
on master.

Linux line-coverage floors live in `tools/ci/coverage-floors.toml`. During
release preparation, the checker can raise each floor to measured coverage
minus 0.5 percentage points, rounded down to one decimal. The ratchet only
raises floors and requires a report with measured lines for every floored
workspace crate. To use a local full Linux report, run
`python3 tools/ci/check-coverage-floors.py --ratchet target/coverage/summary.txt`.

The PR native tier runs the full tier's workspace Clippy over every target with
warnings denied, so a warning only macOS or Windows compiles (a field only
Linux tests read, #537) fails the PR rather than master. It also executes the
native player suite and Windows chrome tests, and builds the production app
without test-support.
On Windows it also runs the application integration harness, so a failure that
only Windows shows is caught before merge (a draft defers the Windows lanes until ready). A ready PR that changes
`crates/iptv-app`, `crates/iptv-player-mpv`, `crates/iptv-cast`,
`crates/iptv-runtime`, a build input (manifests, `Cargo.lock`, `nsh.rev`,
`vendor/nsh-tv`) or the CI plan and workflows runs the same application
harnesses on macOS (`check-plan.py --app-tests`, about 15 minutes), on whichever
runner holds the macOS host checks; the aggregate requires its
`macos-app-verified` evidence. macOS-only paths, such as the File menu and
`host::MACOS` branches, run nowhere else (#466 reached master untested). A draft
defers it as `macos_app` along with the host job that will run it.
Documentation-only and other-host changes skip it.
When a PR also builds the macOS package, the package and the host checks run
on two macOS runners in parallel. In one job, the host suite (about 25 minutes
with the harness) ran after the package build (about 20). That made the job about
50 minutes, the last to finish in most such runs (#334). The nightly full tier
still runs both on the package runner, saving a runner where wall time matters
less.
Nightly and release tiers also execute shared suites on macOS and Windows,
covering filesystem, process and platform behavior beyond Linux. A master
candidate runs its macOS full tier on two parallel runners, split into the same
`app` and `core` parts as Linux (`check-plan.py --part`). The application
harness alone takes about 17 minutes there, and in one job it made the macOS
host the slowest lane on master (#336). iOS compiles in the `core` part. The
nightly run keeps one macOS runner for the host suite and the package. wasm output
and ordinary doctests are checked once on Linux rather than on three hosts.
Cargo manifest and workspace lockfile changes still run native compilation on
all desktop hosts and Android. The desktop installer jobs run when the PR also
changes a packaging recipe or a shipped resource. Updating the generated
package lockfile still runs the lock-graph consistency checks.

Performance journeys retain their approved three repetitions and exact
store-read/player-open ceilings. Their wall-clock values remain informational.
Changing repetitions requires an explicit fixture-policy change. The busy-guide
test requires navigation to mount while another connection holds the SQLite
writer lock, and requires the queued write to save after the lock is released.
It reports maximum key-to-frame latency. On a controlled performance host, run
`IPTV_STRICT_GUIDE_LATENCY=1 bash tools/check.sh pr` to also enforce the 50 ms limit.
The Linux job reuses the app and native player test executables that Cargo
reported during workspace testing. Its scenario timing artifact records
individual child process durations in milliseconds. The manual **Tests**
workflow's `app-test-jobs` input compares four, six, or eight Rust test threads
and sets the same cap on Linux app scenario subprocesses. The dedicated timing
checks run separately.

Fuzz targets run in one job, sharing the pinned tool, sanitizer dependencies
and full corpus cache. Five-minute runs build the instrumented targets before
running up to three targets concurrently. New/shared parser inputs select all
targets, and unknown fuzz target names fail before execution.
Only master refreshes shared Cargo caches. Host, coverage and stress lanes retain
compiled dependencies when a later assertion or coverage floor fails. macOS desktop
previews use a dependency cache for the generated NSH runner workspace. The
scheduled Validation run warms this cache on master. If the exact inputs miss,
macOS pull requests can restore the latest dependency archive for the same
compiler, SDK and runner image family. Cargo still checks the locked graph and
builds the app. This fallback never saves a cache or runs on release candidates.

Windows native tests and installers use separate caches keyed by the MSVC
toolset, Windows SDK, Rust and dependency inputs. The unsigned Windows installer
and macOS package jobs on master can seed the preview caches from their fresh
builds. Those jobs look up cache keys without downloading compiled application dependencies.
Linux desktop packaging does not retain a Cargo cache: packaging runs only for
relevant PR changes or scheduled/full validation, and its large cache competes
with the frequently used host and tool caches. Master candidates do not seed
it, and successful master pruning retires unused entries from its old namespace.

The cache pruner runs after successful master validation and every four hours.
The scheduled run uses the latest successful master push validation's time
window, so it can remove superseded entries when master has advanced.
It skips families whose newest cache was saved after that run, and uses the
same last-access checks as completion-triggered pruning. Run
**Prune superseded CI caches** on `master` to use the same cleanup on demand.

The macOS package setup uses the runner's pkg-config and the pinned libmpv
verified by the package script. Host player tests still have FFmpeg for media
fixtures. On a macOS tool cache miss, packaging tries a 30-day build artifact
for the exact NSH CLI or cargo-about identity. It checks that the artifact
came from a trusted master run and verifies the archive digest before use.
A missing or invalid artifact triggers the locked source build.

The pinned CI tools (the Linux x64 and macOS ARM64 NSH CLIs, Windows
cargo-about and the NSH Android runtime for each ABI) are first restored from
immutable prerelease GitHub releases named by their build key. On a master
push, a job that has to build one uploads it as an artifact and records the
artifact ID in a notice. When that Validation run finishes, **Publish pinned
CI tools** publishes each artifact whose recording job succeeded, even if
other lanes failed or the run was cancelled. It ignores artifacts from failed
or unfinished jobs and runs from pull requests, forks or other events. It
attests a checksum manifest and never replaces a published release: a key
that is already published is verified and skipped.

Master also refreshes the exact-key NSH runtime and Gradle dependency caches.
Unsigned shipping builds use fresh app output directories and may restore
the pinned tools and runtimes. Android candidates compile ARM64 and ARMv7 in
parallel, each with its own pinned NSH runtime cache. Both jobs can reuse the
same Ubuntu package snapshot and start with fresh app build output. A single Gradle job
checks the library architectures, source commit and matching NSH assets,
then packages both ABIs with the generated notices. Signing jobs use fresh
runners.

Ubuntu package snapshots can install offline across runner image refreshes
within the same Ubuntu release, architecture and package list. If the installed
base needs a different package version, apt refreshes the signed indexes and
downloads the missing archives. Master saves the refreshed snapshot. Unsigned
Linux candidates can restore these downloads while compiling the app in a fresh
output directory.

The Android smoke builder links NSH's Linux describe program against Ubuntu's
libmpv runtime and uses FFmpeg to generate media fixtures. Dispatch **Android
smoke** with `cold: true` to bypass apt, Rust, NSH and Gradle caches for a
comparison run. The ARM source check installs compiler prerequisites. The import
stress lane verifies its native compiler, build tools and Perl modules before
using the bounded APT setup. The iOS compile and Rust SBOM lanes use metadata
setup, with MPVKit installed by the iOS check itself.

When the plan selects both production credential persistence and host tests,
the Linux host job runs the credential script with its disposable D-Bus session
and keyring. The aggregate requires explicit success from that step. A
credential-only change still selects the standalone credential job.
When host and iOS checks are both selected, the macOS host job compiles the
iOS device and simulator targets and checks the simulator entitlements. An
iOS-only change or manual dispatch can use the standalone workflow. PRs that edit
either standalone workflow run that workflow even when host tests also run.

Changes confined to the Rust app's test directory run host correctness and
Windows test compilation. Edits to a leaf validation workflow select its
own lane. Validation's transitive local reusable-workflow call graph determines
which workflows participate; workflows outside that graph run only helper checks.
Unrecognised or missing local workflow references keep broad validation. Composite
actions remain shared CI inputs. Workflow/action edits also run pinned actionlint over all workflow consumers.

Markdown at any depth is documentation unless it is embedded or packaged.
`docs/platform-support.md` keeps host checks; font provenance, vendored Markdown and
`tools/mpv-runtime*/**` keep their build/package consumers. Repository issue/PR
templates, CODEOWNERS and Dependabot configuration run helper checks. Unknown
non-documentation inputs and `.gitattributes` retain native validation. A scanner
regression checks Rust `include_str!`/`include_bytes!` Markdown consumers so adding
an embedded document requires an explicit planner exception.

## Windows and Linux-only checks

The planner and parity tests enforce more than crate names: features, target
selection, exact ignored filters, output flags, wrapper delegation and failure
propagation. Windows PRs run the native tier on two runners. The core job runs
Clippy, Win32 chrome/pointer, mpv, and updater checks. The app job runs the
integration harnesses, builds the executable, and checks its icon. Full
validation and direct dispatch run the combined Windows job. A draft pull request runs none of
them until it is marked ready.
Linux's EGL/decode unit tests and GTK native-player harness are Linux-only;
the Xvfb/GTK coverage and performance lanes do not establish Windows or macOS
real-decoder coverage. `IPTV_REQUIRE_PLAYER_TESTS` does not enable those tests
on Windows. A Windows native decoder/GUI test is outside this shared plan.

The Windows setup action uses the same Rust build cache as the other hosts;
only master saves it. Formatting, shell/Python/Kotlin tooling and workspace-wide
`cargo deny` remain additional Linux/macOS wrapper checks. The untargeted deny
audit includes Windows dependencies; `audit-runners.sh` additionally audits the
graph the Windows executable ships, for its own target.

## Required checks

The `validation` job runs even when selection or another lane fails. For master
and manual candidates it also requires the selected unsigned shipping build;
a failed package cannot leave the aggregate green. It accepts
only successful selected jobs and deliberate skips, and rejects canceled,
missing and unexpectedly skipped selected jobs. It also requires helper tests
and successful change detection.

`validation` is the required check on `master`. The `protected-contexts` jobs,
named `test (ubuntu-24.04)`, `test (macos-15)` and `android`, each mirror the
aggregate and are skipped while the repository variable
`PATINA_REQUIRE_AGGREGATE_ONLY` is `true`. Changing branch protection or that
variable requires explicit repository-owner approval.

To roll back to the legacy requirements, first set the variable to false or
remove it, start a fresh PR validation run and verify all three alias jobs
report. Then restore the legacy requirements and verify them before optionally
removing the `validation` requirement. Requiring them while the aliases are
skipped blocks PRs.

## Release artifacts

While a release is pending ([Master pushes](#master-pushes)), master pushes run
the complete `release` validation tier alongside
[Unsigned candidate packages](../.github/workflows/unsigned-candidate.yml). This
replaces master's selective preview installer jobs; it does not add another copy
of packaging. Every candidate has coverage, all native host suites, both emulator
forms, stress, fuzz, iOS adapter compilation and production credential checks,
some of which may be [reused test results](#reusing-a-ready-prs-test-results-on-master)
from a ready PR run of the identical tree.
Unsigned builds check ARM APK/AAB contents, installer integrity and startup, native
sources and SBOMs without release credentials. PRs retain selective desktop
installer checks, ARM source compilation and a single x86_64 debug APK shared by
the tablet/TV emulators. ARM debug APK packaging is manual only; no debug AAB is
built. Gradle unit tests and lint run in the smoke and unsigned-release builds.

The final master job seals a 30-day `release-candidate` artifact: exact source SHA,
workflow run and attempt, full validation plan (including any reused PR run:
its id, attempt, head SHA, tree and lanes) and successful aggregate/build
checks, source and runner locks, NSH/compiler/recipe input hashes, build profile
and ABI selection, and SHA-256 of every unsigned input, SBOM and source archive.
Desktop build-environment inventories retain the actual compiler/tool and system
package versions. This bundle is immutable within the run. When promoted, `candidate-manifest.json`
is published with the final release, covered by its checksums and provenance,
so the build/check/digest record survives Actions artifact expiration.

A tag selects only a successful **master push** of the Validation workflow in this
repository at the **identical commit SHA**. It rechecks manifest identities,
mandatory artifact groups, file inventory and all digests before uploading the
same bytes into the release's isolated signing jobs. PR artifacts, another SHA
(including a squash-equivalent source tree), a failed run or an earlier attempt
cannot qualify. Test results are the one exception, never artifacts: a sealed
plan may name lanes satisfied by a ready PR run of the identical tree, and
selection and promotion accept them only after re-qualifying that run against
GitHub (below). Full candidate tests and unsigned compilation are skipped only
after this verification succeeds. Without a candidate, unsigned builds can run
concurrently with full checks; signing waits for both. Master sealing likewise
waits for validation and unsigned packaging, so a failed check cannot authorize
promotion. Missing/expired evidence runs complete release
validation and the same unsigned build workflow; malformed evidence fails closed.
A manual Validation dispatch with `tier=candidate` exercises full checks and the
unsigned recipe on a branch without sealing trusted evidence or signing. Manual
release/rehearsal runs always exercise the full path and requested matrix,
including optional iOS packaging. Publication still attests the final signed
bytes under the release workflow/tag/SHA and verifies public bytes afterwards.

PR validation cancels older runs of that PR. Drafts postpone the Windows
test lanes (core and application), packaging, the Windows installer, emulator
smoke, fuzz and the macOS application harness with its host job until review:
a draft's Windows lanes cost a runner for a result the ready run has to
produce anyway, and master and merge candidates still run them. The ready run repeats only what the
earlier run at the same commit deferred or did not pass (see "Reusing the draft run when a PR is
marked ready"); with no such run it is a complete run. Open a PR as a draft
while pushing fixups. A draft run always fails its gate, naming the lanes it
deferred, so its result never satisfies the required checks for that commit.
Master validation lets a running candidate finish and keeps only the newest
pending master push. Called release validation
has an independent run-specific group and cannot be canceled by a master push.
On a master candidate with a failed validation or package job, the seal job
reports the failed gate before downloading artifacts. Re-running failed jobs
retries the seal after the gate passes and reuses successful package jobs in the
same run.

### Master pushes

Every merge used to build and fully validate a release candidate: about 270
runner minutes and 37 minutes of wall time per push, 38% of all Validation
minutes between November 27 and December 1, 2026, for about one release a day.
A master push now builds the candidate only while a release is pending. A
release is pending when the workspace version has no `v<version>` tag yet, the
tag already points at the pushed commit, or the version changed since the last
validated master commit. That covers the
version bump merge and any fixes merged before the tag. Tag a commit whose
master run sealed a candidate, and the Release workflow reuses it. Otherwise
the Release workflow runs complete validation and the unsigned build itself,
taking roughly 35 minutes longer.

Any other master push runs the PR tier for every path changed since the newest
successful master push Validation run at an ancestor commit, whether that run
was scoped or a candidate. A push whose run failed, or was replaced while
pending, stays in the next push's plan until a run passes. When that validated
commit is this push's parent and a passing ready PR run tested this exact tree
(the same qualification as [reuse](#reusing-a-ready-prs-test-results-on-master)),
from a pull request into master whose base that commit contains, nothing is
left to run: the plan selects no lanes and only helpers run. No
candidate is built or sealed (`candidate_build=false`; `seal-candidate` skips).
Lanes a scoped push skips do not refresh their master caches; the nightly run,
which selects every lane, still does at least daily.

Coverage floor failures and failures in the full macOS, Windows, and fuzz
suites surface in the nightly run and on the next pending release. The
[master observer](#master-failure-signal-and-bounded-infrastructure-retry)
reports nightly failures.

The plan step writes its base, its changed paths or the qualifying PR run, or
why it builds the candidate, to its summary. The aggregate recomputes a scoped
plan from its recorded paths and rejects any other selection. Any doubt builds the candidate: no
qualifying master run, an API or Git error, or a validated commit that is not
an ancestor. The repository variable `VALIDATION_SCOPED_MASTER` set to `false`
restores a candidate on every master push.

### Narrow PR plans

- **Version bumps.** A PR whose diff from its fork point changes only the
  workspace's own version lines, as `tools/bump-version.py` writes them, plus
  prose (`CHANGELOG.md`) runs Linux host checks and helpers
  (`version_only` in the plan). The changes allowed are `[workspace.package]`
  and `[package]` versions in the manifests, path-package entries in the
  lockfiles and the top-level `version` in `crates/iptv-app/nsh.json`, which must
  still parse. Every version file must carry the new version, so a lockfile the
  bump left stale plans normally. Any other line, a third-party lock entry, or a
  new file plans the PR normally too. Its
  merge builds the full candidate, because the release is then pending.
- **Test-only Rust.** Integration test directories (`crates/*/tests/**`) and
  `tests.rs` or `*_tests.rs` module files never compile into Android, iOS, the
  smoke APK or fuzz targets, so they skip those lanes. Host, Windows,
  macOS application, stress and credential lanes still run them.
  `test-validation-plan.py` checks that every such module is declared under
  `#[cfg(test)]` and that production code never includes an integration test
  file. A `tests/` directory inside `src` is not test-only: iptv-cast's
  `test-support` feature compiles one.
- **Planner and cargo check runner.** `tools/ci/validation-plan.py` runs in the
  PR's own plan and gate jobs and in its helper tests, so it selects no lane.
  `tools/ci/check-plan.py` selects the host and Windows lanes, with the macOS
  application harness. Together with a shared CI input, every PR lane runs
  (`SCOPED_CI`).

### Reusing a ready PR's test results on master

A squash or merge of an up-to-date PR produces a master commit whose tree is the
PR head's tree (PR #489's head `51e5a83e` and master `0d1c1b82` share tree
`79c5dad6`), so the master push would repeat tests on identical sources. Set the
repository variable `VALIDATION_REUSE_PR_RESULTS` to `true` to let the master
push plan reuse them; unset or any other value runs every lane (the default).

The plan looks among the 50 newest successful `pull_request` Validation runs for
one that qualifies, newest first. A run qualifies only if it is this repository's
`validation.yml`, its head is a branch of this repository (never a fork), its
latest attempt concluded success with `plan`, `helpers` and the `validation`
aggregate successful (a draft run always fails its aggregate), its head commit's
tree equals the pushed commit's tree, and the pushed commit's parent is an
ancestor of the PR head. GitHub tests a PR merged with the base of that time;
because master only moves forward, that base was an ancestor of the head too, so
the tested tree is the head's tree. An identical tree also means an identical
workflow, planner and tier contract.

Only lanes whose PR run executes exactly the release tier's checks can be
reused, and only when that attempt shows them executed and passed: the Linux host
parts (`host / host-tests (ubuntu-24.04, core|app)`; PRs skip only the allocation
modules, which the stress lane runs), `smoke` (build, streams, tablet and TV),
`stress`, and production credentials (standalone or the step on the Linux core
part).
The macOS and Windows full host suites (PRs run their native tiers), fuzz over
every target, iOS, helpers, the unsigned candidate packages and `seal-candidate`
always run on the master SHA. With Linux reused, credentials run in their own job
unless they were reused too, and the macOS host still reports its evidence to the
aggregate.

Any doubt runs every lane: no qualifying run, an API error, an incomplete job list
or an unexpected record. The plan step writes what it reused, or why not, to its
summary. The seal re-qualifies the recorded run before binding it into the
manifest; release selection does again before trusting a sealed candidate, and
promotion requires that every lane the master run skipped is covered by a run
that qualifies at promotion time. The plan job reads runs, jobs, commits and
comparisons with the workflow's existing `contents: read` and `actions: read`.
Reused lanes do not refresh the caches they save on master (the Linux host Cargo
cache, Android smoke dependencies and fixtures); the nightly run and any push
without reuse still do, and the cache pruner never removes a family's newest entry.

### Planning a PR push from its last ready run

A PR that already passed a ready run is often updated only to merge master,
for example to resolve a conflict in documentation. Planning from the whole PR
diff (`base...head`) would then rerun every lane the PR's Rust changes selected,
even though that code is unchanged. By default such a push plans only from
what the PR's own patch changed since that run. Setting the repository variable
`VALIDATION_INCREMENTAL_PR_PLAN` to `false` is the kill switch: every push then
plans the whole PR. Any other value, or none, leaves incremental planning on.

This applies to `synchronize`, `ready_for_review` and `reopened` events. The plan
step looks among the PR branch's 100 newest `pull_request` Validation runs, of
any conclusion, for the newest successful one that qualifies. (The list is not
filtered by status, for the reason given under "Reusing the draft run when a PR
is marked ready". A PR with more than 100 runs since its last passing ready run
plans the whole PR.) To qualify, a run must:

- be this repository's `validation.yml`, with a head branch in this repository
  (never a fork);
- be for this PR number;
- have a latest attempt that completed with success, with `plan`, `helpers` and
  the `validation` aggregate all successful. A draft run always fails its
  aggregate, so success proves the run was ready.

That run's head must be an ancestor of the new head. Otherwise, after a
force-push or rebase, the whole PR is planned.

For each path, the plan compares the PR's change at the earlier head (its file
at merge-base and at head) with the change at the new head. A path counts when
the two differ. This covers a path the PR changed again or reverted, a new
path, and a path the PR changes that master also changed, because that merged
combination was never tested. The existing selection then runs on those paths.
A documentation-only resolution plans no heavy lanes, and a Rust fixup plans
that Rust change's lanes.

Paths that only master changed are not counted. Master's own push Validation
already tested them, and the post-merge master Validation tests the merged
result. The trade-off: a semantic interaction between master's new code and
unchanged PR code (for example, master renames a function the PR calls) is not
caught before merge. Master's post-merge run catches it. The merge queue, if
enabled, still plans the whole PR.

If the planner contract (workflows, actions, `tools/ci/validation-plan.py` and
the other CI inputs, or `fuzz/Cargo.toml`) changed in the PR's patch or in any
master commit since the earlier run's fork point, the whole PR is planned. A
master commit counts even if the PR has not merged master, because each run
tests the PR merged with the current base. GitHub no longer reports which base
the earlier run tested, so the fork point serves as a conservative lower bound,
and a change that master later reverted counts too. Merge commits on master count
by their diff against the first parent, so an edit made only while resolving a
merge is not missed. Any other doubt does the same: no
qualifying run, an API or Git error, a fork, a missing commit, or more than one
merge base. The plan records the run it relied on (`incremental`: run, attempt,
earlier head and the paths it planned) in the plan output. The step summary says
which run was used, or why none was. The aggregate rejects a malformed record
and any record outside the PR tier. The plan job reads runs and jobs with the
workflow's existing `actions: read`, and the comparison is local Git over the
full-history checkout.

### Reusing the draft run when a PR is marked ready

A draft postpones work that the ready run would have to repeat. When the
macOS application harness is selected, its entire host job waits until review,
including any iOS compilation it would perform. Other drafts keep their
reusable macOS host checks. Editing the standalone iOS workflow still tests
it directly. Fuzz waits until review because the jobs API cannot prove
which targets ran. Set the repository variable
`VALIDATION_DEFER_REPEATED_DRAFT_JOBS` to `false` to restore draft host, iOS
and fuzz work while still deferring the app harness, installer, packages and smoke.

The draft aggregate fails on purpose. Marking the PR ready at the
same commit used to rerun every lane, including the ones the draft run had just
passed. Now the `ready_for_review` run reruns only what the draft deferred and
any lane that run did not pass. Setting the repository variable
`VALIDATION_DRAFT_READY_REUSE` to `false` is the kill switch. Any other value,
or none, leaves this on.

The plan step lists the PR's `pull_request` Validation runs at this exact head
commit, with no `status` filter: with one, GitHub's list has left out a finished
run that the same query without it returned (the draft run of #617, which was
then repeated in full). The newest earlier run decides (a lower run id than
this run's), and never an older one.
The run is read again by id, and that reading is the evidence. Its latest
attempt must:

- be this repository's `validation.yml`, for this PR number and head branch,
  with a head in this repository (never a fork);
- be at this very commit, completed with success, failure or cancelled;
- have `plan` and `helpers` successful;
- unless it was cancelled, have a `validation` aggregate that reached its
  verdict.

Marking a PR ready while its draft run is still going cancels that run. The
lanes it had already finished are reused all the same: a cancelled run has no
verdict to reach, and each lane below counts only when every one of its jobs
finished and passed. A job the cancellation stopped, or never started, is not
proof, so that lane runs again. The cancellation takes about half a minute to
complete; the plan step reads the run again every 5 seconds for up to 2 minutes
by the clock, and runs every lane if it still has not ended.

One case drops the reuse altogether. The Linux and Android lanes take the
advisory check as an input. When this run plans from an earlier ready run and
that adds the advisory check a whole-PR plan would leave out (the PR changed a
lockfile, passed, and then put it back), a draft run that planned the whole PR
ran those lanes without the check, so every lane runs.

The run's own conclusion is not trusted or used. Each lane is reused only from its
own jobs in that attempt:

| Unit | Jobs that must pass |
|---|---|
| `host-linux` | `host / host-tests (ubuntu-24.04, core)` and `(…, app)`, with their host tier step |
| `macos-host` | `host / host-tests (macos-15)`, with its host tier step |
| `windows` | `windows / windows (core)` and `windows / windows (app)` |
| `android` | `android / android-check` (packaging is skipped on PRs) |
| `stress` | `stress / memory` |
| `ios` | `ios / compile`, or the iOS step in the macOS host job |
| `credentials` | `credentials / isolated-broker`, or the credentials step in the Linux core job |

Each required job must appear exactly once and pass. Any other job of that
called workflow must pass or be skipped. These lanes take the same inputs in
draft and ready runs.

Some lanes always run again:

- `helpers`;
- fuzz, because its targets are not recorded in the job list;
- the deferred lanes.

The macOS host checks are reused only when the ready plan does not select the
application harness. The harness runs inside that job, so otherwise the job runs
again with it. With Linux reused and macOS still needed, the host workflow runs
only its macOS part.

The earlier run tested this commit merged with an earlier base. If any master
commit since the PR's fork point changed the planner contract (the inputs listed
in the previous section) or a file the PR changes, every selected lane runs.
This counts reverted changes and edits made only in a merge commit. Master
changes to other files are treated as in the previous section.

Any doubt runs every selected lane: an API or Git error, a fork, or no
qualifying run. The plan records the run it relied on in the plan output
(`draft_reused`: run, attempt, head and the units it skipped). The step summary
says which run was used, or why none was. The aggregate rejects:

- a malformed record;
- a record outside a ready PR run;
- a reused lane that is still selected;
- reused macOS host checks that are still routed.

A ready run that took Linux results from its draft does not itself list those
jobs. A later master candidate therefore never reuses them through
`VALIDATION_REUSE_PR_RESULTS`; it runs them.

Release and master share the unsigned package recipe. The release retains signing, final artifact smoke,
attestation and publication. Failed stages can be rerun without rebuilding passed
package jobs; never use **Re-run all jobs** when preserving those artifacts.

The helper lane owns Python/shell lint and helper regressions once per validation.
It runs in parallel with the host lane, and the aggregate requires both.
`tools/check.sh` retains all helper and lint checks locally. A docs-only selection still exercises
the planner and aggregate contract without setting up compilers.

Performance policy uses the PR/merge-group base or master's `before` commit. Tag,
manual and scheduled runs use the checked-out source commit's first parent, never
a tag push's previous target. Shallow history is fetched before deciding whether
the source is a root; an explicit missing base is fetched by SHA or fails closed.
Only an actual root or a base predating performance policy bootstraps the policy;
missing explicit objects cannot waive baseline review.

Android's final signed APK/AAB retain native ABI, notices and selected-certificate
verification. macOS checks the final disk image, and a fresh Windows job without
signing credentials installs, launches and uninstalls the final installer before
publication. The x86_64 development smoke APK exercises candidate behavior; it
is not evidence of shipping ARM playback. Tablet/TV device validation remains
necessary for that architecture-specific behavior, without adding a new CI
approval or environment gate.

After a tagged release is published, a fresh job downloads the public assets,
checks their exact inventory and hashes, and verifies provenance against the
release workflow, tag ref and candidate commit. It performs no compilation and
does not replace or mutate a public release. A failure reports a verification
problem with the published bytes.

## Local commands

```bash
# Existing complete Linux validation, including isolated GTK lifecycle smoke.
bash tools/check.sh
# PR correctness tier: allocation measurements run through the selected stress lane.
bash tools/check.sh pr
# Inspect exact commands without compiling (--app-tests: a ready PR reaching macOS app paths).
python3 tools/ci/check-plan.py list --tier native --host macos --json
python3 tools/ci/check-plan.py list --tier native --host macos --app-tests --json
# Nightly/release allocation fixtures, including the ignored large EPG case.
bash tools/ci/import-stress.sh
```

Linux native lifecycle checks require `Xvfb`, software GL, and the pinned media
runtime. `native-gtk-back-input` also needs `libXtst`: it sends real Escape,
Alt+Left and mouse back events to the app's window, which the headless
scenarios' `back()` does not. All fixtures and network traffic are synthetic. Hosted CI uploads Cargo
timing reports, coverage and performance reports. Compare critical-path duration
and total runner-minutes after master caches warm; cold runs and queue time are
not steady-state measurements.

## Measuring CI changes

Run `python3 tools/ci/stability-report.py --days 2 --runner-timing` to see
median and P90 waits by platform and the runner minutes spent on cancelled
Validation runs. This option fetches jobs even for successful and cancelled
runs. Timing covers single-attempt runs only. It excludes unassigned jobs
and measures wait from job creation to start, so it includes scheduling
delay and misses any wait before GitHub creates the job. Cancelled minutes
include work completed before cancellation and can overlap across runners.

`tools/ci/validation-timeline.py report` analyzes downloaded run, job and log
snapshots of successful PR runs offline, and `compare` compares two reports (see
`--help`). A speedup claim needs actual before and after cohorts of at least 20
comparable runs each, captured with their query; replays and models are not
after measurements. Keep raw snapshots outside the repository.

Any change that overlaps the Android smoke build with its emulator jobs, or
reuses an APK, must bind the APK bytes to the checked-out commit, producer run,
attempt and digest, handle failed-job reruns, fail closed on stale inputs,
cancel promptly when the producer fails, keep cold-build deadlines and exercise
both tablet and TV lanes.

### Candidate handoff pilot

[`candidate-handoff-pilot.yml`](../.github/workflows/candidate-handoff-pilot.yml)
is an experiment, not a production lane
([#336](https://github.com/teng-lin/patina-iptv/issues/336)). It builds a Windows
release executable on one runner and packages it on another, beside a cold
control. Its jobs run only on the `ci/candidate-artifact-handoff-336` branch, by
push or manual dispatch, with read-only permissions and no secrets, publication
or callers; artifacts are prefixed `pilot336-`.

The consumer takes expected digests from trusted `needs` outputs, verifies the
producer job, attempt and artifact through the API, and independently
fingerprints source, locks, recipe, toolchain, native inputs and runtime. Only
an explicit `cold` request or a proven absent or expired artifact falls back to
a local build; every mismatch, unsafe archive or API error fails. The one
normalization is the line order of Rustup's `lib/rustlib/components` receipt.
`tools/ci/candidate-handoff.py` implements this contract. Adopting it needs a
separate change and measurements of the integrated critical path.


## Runner setup and re-runs

Hosted runner setup must fail fast, not consume a job's whole timeout (#159).
`.github/actions/setup` installs Linux packages through `tools/ci/apt-install.sh`.
Each download attempt is bounded to four minutes, each list refresh or dpkg
repair to 90 seconds, and each offline install to three minutes. On GitHub's
Ubuntu runners, known cloud archive URLs use Canonical's HTTPS archive first,
with mirrors.edge.kernel.org behind it in the same mirror list
(`/etc/apt/patina-archive-mirrors.txt`): kernel.org is hosted apart from both
Canonical and GitHub's Azure mirror, so the first attempt survives an outage of
the archive alone.
Where the image keeps Ubuntu's entries in `ubuntu.sources`, the script and the
source index refresh (`tools/ci/enable-deb-src.sh`) read that file alone: the
jobs need only Ubuntu packages, and an outage of one of the image's vendor
feeds would fail the refresh. A job needing a vendor package must change this.
APT checks candidate versions for the requested packages after each refresh.
If the archive rewrite fails, the script retries with the runner's configured
mirror. If those sources also fail or the rewrite does not apply, it can select
an independent Ubuntu source for the runner's suite and architecture, signed with
the system Ubuntu archive keyring. The script keeps the image's own entries in `/etc/apt/patina-configured/` while the archive is in
use, so a later call in the same job (package-linux.sh after setup) also falls
back to them instead of to the archive again. Those entries use the runner's
mirror list (`mirror+file:/etc/apt/apt-mirrors.txt`: GitHub's Azure mirror,
then archive.ubuntu.com, then security.ubuntu.com), where apt moves to the
next mirror whenever one fails. Every other Ubuntu download in CI goes through
that list, with mirrors.edge.kernel.org added last (`tools/ci/apt-mirrors.sh`),
from the start: the source package indexes and `apt-get source` downloads
(`tools/ci/enable-deb-src.sh`, skipped entirely when the Linux source cache
already holds every bundled version, docs/release.md) and the AppImage smoke
image, when a job has to build it (below). The historical `.dsc` fallback in
`native-sources.py` fetches the `.dsc` itself only from archive.ubuntu.com or
Launchpad, over HTTPS for its transport trust, since it is the only record of
that version's checksums; the files it lists may also come from kernel.org. The
mpv runtime builders use a dated snapshot.ubuntu.com on purpose.

The Linux package smoke images (`tools/ci/Dockerfile.*-smoke`: Ubuntu, Fedora
and Arch) are prebuilt on ghcr.io by the **Smoke images** workflow on master
and weekly. Each tag is a digest of the image's Dockerfile, the files it copies
and, for the RPM and pacman images, the dependencies `package-linux.sh`
declares, which the image installs ahead of time (`tools/ci/smoke-images.py`).
`check-linux-packages.sh` pulls the image for its checkout and installs the
package in it offline, so a package job downloads nothing from a distribution
mirror. When no image matches (a PR changing one of those inputs, until master
publishes it) or ghcr.io does not answer within five minutes, the job builds
the image itself from the mirrors, as it did before. The images are public
packages of this repository, so jobs pull them without credentials. apt refreshes signed
indexes and can reuse completed downloads across attempts. The install starts after the download
finishes, and a failed install gets one offline retry after dpkg repair.
apt gives up on a connection that sends nothing for 30 seconds.
The script skips the image's initramfs and
man-db rebuilds, which GTK's udev/systemd upgrade otherwise triggers. Every
workflow step using the setup action has its own `timeout-minutes`, and a job
needing further Linux packages names them in the action's `apt-packages`
input, or calls the script, rather than running its own `apt-get install`.

Package lists and downloaded `.deb` files are cached under a key naming the
runner image (`ImageOS`/`ImageVersion`), the Ubuntu release, the architecture,
the package list and the snapshot format version. A new runner image can reuse
the archives for the same Ubuntu release and package list. Each snapshot
records when to use the Canonical archive's indexes. A gap in a restored cache
triggers a refreshed download. Master and nightly
populate shared entries for each runner image and package list. Cold installs
use the mirror's current packages. Linux packaging keeps recommended packages because it bundles runtime modules and copyright
files from the build host. Android ARM type checking and SBOM generation use
smaller prerequisite sets.
The Linux host cache also covers `hosts/tizen-nsh`, which has its own workspace
and lockfile.

The Linux source archive collector runs up to three source packages at a time,
bounds apt and download calls, and reports each source package as it starts.
If the exact cache misses, it can restore the previous archive snapshot. Apt
downloads the missing files and the collector verifies each file against the
source metadata. The saved snapshot holds only the files used by this build.

The Android smoke build caches dependencies for the generated NSH runner
workspace using the committed runner lock, NSH pin, compiler, NDK, host library
versions, ABI, and profile. The generic pinned NSH runtime has a separate cache.
The development APK disables LTO and records Cargo timings. A manual Android
smoke run can select ThinLTO for comparison.

Two other downloads have refused hosted runners for a while. The native runtime
fetch (`tools/ci/native_candidates.py`) retries a published release asset after
5, 15 and 45 seconds on HTTP 403, 408, 429, 500, 502, 503 and 504 and on
connection errors. A 404 still means an unpublished pin and selects the tested
candidate; a refusal never does, and the checksum applies to every download.
Maven Central has answered builds without a Gradle cache with HTTP 429, so on
GitHub Actions `hosts/android/settings.gradle.kts` asks Google's mirror of it
first, with Maven Central serving what the mirror lacks. Strict dependency
verification applies to both. Gradle does not fall back to the next repository
when one answers with an error, so a mirror outage fails the build.

The **Import stress** job reports setup, build, test, observed runner OOM kills,
and allocation-budget failures in its log. Investigate a budget failure using
the measured Rust and SQLite allocations and the limits printed by the tests.
For transient setup failures or runner outages, rerun only failed jobs on the
same workflow run. GitHub assigns a fresh runner for each retried job:

```bash
gh run rerun <run-id> --failed
```

This keeps successful jobs and their artifacts. Use the run's **Re-run failed
jobs** button in the Actions UI, never **Re-run all jobs**.

## Executable inputs and production-only behavior

`docs/platform-support.md` is consumed by a core test and selects host validation;
`docs/development.md` is consumed by helper tests and selects those tests. Changes
to lint and line-length wrappers execute the wrappers in the host lane. Other
prose-only changes retain inexpensive planner validation. Every workspace crate
has a Linux line coverage floor. SQLCipher coverage includes its initializer
suite and the store's isolated process tests.
Linux also builds workspace rustdoc with warnings denied, keeping API links valid.

The iOS lane prepares the checksum-pinned MPVKit frameworks and checks both device
and simulator Rust targets without signing credentials. It builds the simulator
library and checks it carries the Keychain entitlements the simulator needs
([iOS simulator validation](testing.md#entitlements)). It establishes
compilation, not simulator execution, signing or iPad playback. Linux production credential
validation compiles without test-support, checks that the exact ignored broker test
exists, then runs it inside a fresh D-Bus session and disposable Secret Service home.
It never inherits the login bus, display or keyring. Package window startup remains
separate from persistence/reopen evidence.

Full nightly validation selects native, portable and behavior lanes plus desktop
preview packaging. Master/release candidates replace preview packaging and ARM
compilation with the checked unsigned shipping artifacts. The release depends
on the candidate's full validation, never a different nightly SHA. Workflow failures
remain visible in Actions; maintainers should enable GitHub workflow-failure
notifications and inspect the full nightly result before release preparation.
The [master observer](#master-failure-signal-and-bounded-infrastructure-retry)
maintains a tracking issue for scheduled and master push failures. Account notification settings
remain the maintainer's choice.

## Native dependency publication

A native runtime pin (`tools/mpv-runtime/runtime.json`,
`tools/mpv-runtime-unix/runtime-*.json`, `tools/mpv-runtime-ios/runtime-ios.json`)
merges before its release exists. Pull request packaging fetches the tested
`mpv-runtime.yml` artifact recorded in `tools/ci/native-candidates.json`, and
[`promote-native.yml`](../.github/workflows/promote-native.yml) publishes the
exact bytes as the pin's release after the merge. Unsigned candidate and release
packaging fetch only the published release, which also carries the
corresponding sources. A pin whose promotion failed therefore showed up only
when a release was cut, hours after the merge (the 0.1.16 macOS candidate).

`tools/ci/native-pins-published.py` requests every pin's runtime and source
asset without credentials (a token would also see drafts) and fails on anything
but a redirect to public storage. It runs:

- in Validation's `helpers` job on every master push, the nightly run, manual
  and release-called runs, and a version-only (release) pull request. A master
  push skips the pins it changed itself, since `promote-native.yml` publishes
  them at the same time; the next master run or the nightly run checks them. A
  failure turns master red, and the
  [master observer](#master-failure-signal-and-bounded-infrastructure-retry)
  reports it;
- after promotion in `promote-native.yml`, whose `report` job opens a
  `CI: native dependency promotion failed` issue on failure and closes it on
  the next success;
- at the start of the Release workflow, before anything is built.

To recover, read the failed promotion run, fix its cause and re-run it, or
publish the verified draft release. The tag ruleset must allow the promotion to
create `mpv-runtime-*` tags.

## Dependency update candidates

Cargo has no Dependabot version-update entry, because Dependabot cannot fetch the
sibling NSH manifests. The weekly and manual
[`dependency-candidate.yml`](../.github/workflows/dependency-candidate.yml)
checks out the pinned sibling, updates Cargo.lock, checks dependency policy and
runs the host PR plan, then retains the candidate lockfile and patch even on failure.
It has read-only permissions and never pushes, posts or opens a PR. Maintainers
review the diff, reconcile generated shipping-runner locks and submit it through
normal PR/native/package gates before adoption. Actions and Gradle updates remain
on Dependabot. A workflow definition is not evidence its scheduled run passed.

## Master failure signal and bounded infrastructure retry

[Master Validation alert](../.github/workflows/nightly-alert.yml) observes
completed scheduled and master push Validation runs on master. Master push runs
are not a merge gate, so without it a failure that only master runs (for
example the full macOS host suite) went unnoticed across several merges (#466).
It executes only the observer
from the trusted default branch, without downloading run artifacts. Its token
can read contents/checks, update issues and re-run Actions. It does not modify
the Validation plan, selected lanes, aggregate gate or required checks.

The observer creates one bot-owned tracking issue with a stable hidden marker,
updates it on failures and reopens that same issue on a later failure. Each
record names its event (`schedule` or `push`), and the issue shows the latest
run of each. It stays open while either event's latest observed run is
unsuccessful, and closes once both have succeeded: a successful push does not
hide a failed nightly, nor the reverse. Push runs that concluded `skipped`, and
`cancelled` push runs whose jobs did not fail, are not recorded: master
validation cancels the pending push a newer push replaces, which says nothing
about master's health. A cancelled push in which a real job (not the gate or
another proxy) had already failed or timed out is recorded as a failure, so a
superseded run cannot hide a red master. The issue records
run/attempt links, unsuccessful jobs and, for schedules, schedule delay
separately. Duplicate deliveries and
out-of-order events are harmless. A workflow concurrency group serializes issue
writes, and each observer reconciles the ten most recent runs of each event so
replacement of a pending observer does not drop the previous result. The
journal retains thirty attempts per event (frequent pushes cannot evict the
reconciled schedules or their retry claims) and the issue displays twenty.
Missing/corrupt state and API errors fail the observer visibly rather than
discarding retry history. Journals written before push runs were observed read
as scheduled records.

Only scheduled runs are retried automatically. A failed master push is reported
and never re-run by the observer: a re-run joins the `validation-master`
concurrency group and could displace a newer pending push. Re-run a push's
failed jobs manually (see [Runner setup and re-runs](#runner-setup-and-re-runs)).
An automatic retry requires the newest scheduled run's first attempt to fail
solely because a selected job was cancelled before any steps and its check has
the exact GitHub annotation: “The job was not acquired by Runner of type hosted
even after multiple attempts”. The aggregate and legacy proxy failures are
consequences of that abandoned lane. A missing log, generic cancellation,
execution timeout or mixed product failure cannot qualify. This deliberately
covers the observed runner-acquisition failure; other runner losses need new
positive evidence and tests before eligibility expands.

The observer records its one retry claim in the issue before calling GitHub's
[re-run-failed-jobs API](https://docs.github.com/en/rest/actions/workflow-runs#re-run-failed-jobs-from-a-workflow-run).
That endpoint re-runs failed jobs and their dependent jobs, preserving successful
selected lanes and re-evaluating the aggregate gate. If the API response is
ambiguous or rejected, the claim remains visible and no automatic second request
is made; investigate and retry manually if appropriate. A second Validation
attempt never qualifies for another automatic retry. Alert API failure leaves
the observer red and requires normal Actions monitoring.

### A pull request does not wait for a macOS runner that never came

The Mac tests also run in a separate Mac session, so a pull request does not
wait for the macOS host job when GitHub never gives it a runner (owner decision
21; a second attempt is not needed). The gate (`validation-plan.py gate`,
`waive_unacquired_macos_host`) turns its failure into a visible warning in the
job log and step summary (“macOS runner not acquired for host / host-tests
(macos-15) … Ignored: …”) instead of a red gate. It does so only when all of
these hold: the plan is a plain pull request plan (not a draft, a scoped master
run or a master candidate; nightly and release tiers never qualify), the job
is `host / host-tests (macos-15)`, every unsuccessful job of the attempt is
that job cancelled with no step and the exact annotation of the previous
section, and every gate error is one its absence causes (`selected host`, the
macOS host or application harness evidence, the iOS evidence it carries). A
macOS job that ran and failed, any other unsuccessful lane (including macOS
packaging and the standalone iOS compile), a generic cancellation, or a lookup
that fails keeps the gate red. Only `pull_request` events qualify (not
`merge_group` or dispatch). A waived run records it in its `validation` job (step
“Record the waived macOS host job”) and is never taken as evidence that the macOS
tests passed: the incremental planner and the scoped-master and candidate reuse
lookups skip it, so a later push or the merge to master still runs them. The
master observer's retry of scheduled runs is unchanged.

### Flaky test ledger

[Flaky test ledger](../.github/workflows/flaky-ledger.yml) keeps one more
bot-owned issue, **CI: flaky test ledger**, written by
[`flaky-ledger.py`](../tools/ci/flaky-ledger.py). It runs after every completed
master push or scheduled Validation run, in its own concurrency group, so it
never delays the alert above. Each run checks every attempt of the twenty most
recent push and scheduled runs, so an observer that GitHub replaces while it
waits loses nothing. The exception is a re-run of an older run that has already
left that window.

For each failed job of an attempt not yet recorded, it reads the job's log as
text and never runs anything from it. A job that hit `timeout-minutes`, or
whose runner never started, reports `cancelled`, so its failure annotation
decides. A job cancelled for a newer run is not a failure. The gate jobs repeat
their lanes, so they count only when no lane failed: `seal-candidate` first,
otherwise the gate that failed on its own. It records:

- the tests that panicked, by name, using the same parser as `check-plan.py`
  (a wrapped child failure counts once). A panic outside the failed tests (a
  background thread) is named with its source location;
- `seed=0x…` values, so a soak failure can be replayed;
- coverage floors that were missed, by crate;
- otherwise the failed step (or that it timed out, or never got a runner)
  and its last error-like output line with the exit code;
- what the same job did on the merged pull request's own Validation run:
  passed, also failed, or not run. Manual runs at the same commit don't count,
  and a lane that PRs split (such as `windows / windows (app)`) matches its
  master job.

**A test that passed on its PR and then failed on master is usually flaky**,
or it interacts badly with another merge. Each failed attempt gets one comment,
posted before the journal records it and marked so that a retry never repeats
it. The issue body ranks failures over the last 30 days by the number of
distinct master commits affected, breaking ties by total failures. A retry
or another platform failing on the same commit adds to the failure count
without increasing the commit count. Green runs refresh the table so old rows
age out. The journal in the body keeps 60 days, at most 200 failures and 100
attempts, cut further if needed to stay under GitHub's body limit. One job
keeps at most 20 failures, so a broken merge cannot push out the rest of the
history. An attempt that cannot be read (for example, a log request that keeps
failing) is left for the next run; the others are still recorded, and the job
then fails so that the problem is visible. The ledger
only records: it never re-runs, quarantines or closes anything. Use it to pick
which flaky test to fix next.
