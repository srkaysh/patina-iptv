# Architecture records

Run the architecture tests after a shell change. Bless mode updates mechanical
inventories, including added rows, and lowers existing ratchets. It can remove
obsolete exceptions. Review the diff, then run the checks without bless mode
so the harness reads the updated files.

```sh
IPTV_ARCHITECTURE_BLESS=1 cargo test --locked -p iptv-app --features test-support --test app -- architecture::
python3 tools/ci/check-plan.py architecture
```

The refreshable inventories are `root-functions.tsv`, `runtime-ports.tsv`,
`screen-references.tsv`, `store-root-operation-edges.tsv`, `test-tiers.tsv` and
`wiring.tsv`. A count increase in a ratchet or a new exception requires review.

Per-tree and per-root-file counts are reported, not checked in: owner
parameters, `root::` call sites, ambient `runtime()`, `schedule()` and
`settings::` calls, view runtime and settings references, and each root
file's public functions and forwarders. The coupling scanner writes them to
`architecture-counts.tsv` for a PR's head and merge base, and the report shows
the totals and each tree or file that changed. The architecture tests only
keep the trees where a count must stay at zero (`ABSENT` in
`architecture/limits.rs`), and no shipped function may take the whole `Ui` or
write a signal through a UI handle.
Keep hand-edited TSV files sorted with one record per line. Give a new shell
static its reason. A static (or `thread_local!`) that test code writes and two
or more non-isolated tests reach needs scoping per test, `isolated!()`, or a row
in `shared-test-hooks.tsv` (file, static, owning functions, why it is safe); the
list only shrinks (docs/test-stability.md, category 12). A new store under `src/stores/<name>.rs` is checked alongside
its matching `screens/<name>_view.rs` or `library_ui/<name>_view.rs` and
`shell/ports/<name>.rs` when present. The equivalent `mod.rs` paths also work.
For a different ownership layout, the reviewed `converted-stores.tsv` maps
each store name to store, page and live-port files. Separate multiple paths
with commas and use `-` for an empty set.

Two hand-edited files back the workflow-site section of the coupling report.
`feature-map.tsv` maps each file under `playback/`, `guide/`, `screens/` and
`library_ui/` to its feature by path prefix (`-` marks a file that is not
feature code); `root/` maps by directory and composition trees are skipped. A
file with no row fails `every_source_file_has_a_feature_or_is_not_feature_code`
and the report. `operation-owners.tsv` registers owners and leaves by file and
function with a workflow and a reason; it is never blessed, because
`root-functions.tsv` is regenerated and would erase hand-written rows. A row
for a function that no longer exists fails the architecture tests. Keep both
sorted.

CI scans crossings and other coupling metrics for the PR head and merge base.
The resulting files are published in the `coupling-report` artifact. Run the
same report locally from the repository root after committing:

```sh
report_directory=$(mktemp -d)
python3 tools/ci/coupling-report.py --head HEAD --base origin/master --scan-output "$report_directory"
```

The report uses `converted-store-needs.tsv` and `root-caller-ledger.tsv` as
historical ownership evidence. Add feature hooks in code. The report includes
source line counts, the architecture counts, crossings with their owner evidence and
return slots, runtime state access, and answers when a window has no store.
For playback-to-chooser dependencies it shows counts from `playback/` and from
its feature modules in `root/`, plus their union. The artifact names the caller
files for each operation. Scanner fixtures run in the app test harness.

### Reading the structural coupling report

Fresh scans classify each side with the same scanner. The third column of
`root-functions.tsv` splits the former `feature-operation` label into `fact`,
`decision` and `command`. Window entry evidence, workflow and forwarding
labels remain intact. The reporter still accepts older three- and four-column
inventories. Without scans on both sides it omits the category deltas.

Review the following generated files in each side of the CI artifact.

| File | Row and purpose |
|---|---|
| `operation-roles.tsv` | Root or store function path and inferred role, even for entry points. Signatures, verb conventions and return types suggest actions and decisions. |
| `operation-categories.tsv` | Caller file, operation and primary category for each distinct edge from `store-root-operation-edges.tsv`. |
| `root-call-categories.tsv` | Caller file, target, category, relation and count. This joins roles onto `root-call-sites.tsv`, which counts explicit call tokens, including repeats. |
| `protocol-candidates.tsv` | File, function, earlier operation and later operation. Review whether the caller really has to perform both operations in order. |

The edge table counts newly added and removed identities separately. A retained
edge that changes role affects the category deltas only. A raw fact that is
also a forwarder still counts once. Category 5 counts forwarder declarations.
Category 3 counts calls between root modules. Same-feature calls are shown
separately and excluded from the historical root-to-root total. A call
count uses the operation's role, even when the distinct file edge is
labelled as a protocol or a variant. A file can use the same operation in
several unrelated functions.

For review, a boolean decision with a matching store method that posts a
notice is a possible notifying guard. Keep this command subtype separate for
historical comparisons. Calling it once does not create a two-call protocol.
A boolean query ending in a conjunction or disjunction, or a direct untracked
read of that query, suggests a composed decision. A decision followed by a notification
marks the notification edge in that file. An untracked variant counts as
duplication only when that file also uses its counterpart. An explicit store
lookup counts as ambient access. Unresolved labels stay visible.

These are source patterns. The protocol scan groups calls to distinct
functions on the same feature within a lexical path, separates sibling match
arms, if branches and deferred callbacks, follows immediate untracked reads, and looks for import cancellation tracking
before submission on the same named receiver. It does not prove reachability,
resolve all aliases, expand macros or infer effects across functions. A
rendering read may be legitimate. Check the code before considering a change.
