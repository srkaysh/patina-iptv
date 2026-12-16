#!/usr/bin/env python3
"""Render coupling tables from architecture data at two Git revisions."""
import argparse
from collections import Counter
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[2]
DATA = "crates/iptv-app/tests/app/architecture-data"


# The primary role partitions each inventory. Lateral distance, forwarding and
# possible protocols are overlapping annotations, never extra edges.
LABELS = {
    "fact": "1 · Fact",
    "guard": "8 · Notifying guard (legacy)",
    "paired": "2 · Query then notice",
    "ambient": "4 · Ambient access",
    "variant": "6 · Variant duplication",
    "decision": "7 · Decision",
    "command": "8 · Command",
    "wiring": "9 · Wiring",
    "type": "10 · Type import",
    "unknown": "Unresolved",
}


class Categories(NamedTuple):
    edges: dict[tuple[str, str], str]
    call_rows: list[tuple[str, str, str, str, int]]
    calls: Counter
    relations: Counter
    pairs: int


def categories(ref, edges, counts):
    """Classify both archived sides with the same scanner. Never infer a missing scan as zero."""
    rows = load_rows(ref, "operation-roles", 2, key_columns=1)
    if rows is None:
        return None
    roles = dict(rows)
    if set(roles.values()) - LABELS.keys():
        raise ValueError("unknown operation role")
    protocols = load_rows(ref, "protocol-candidates", 4, required=True)
    notices = {
        (file, second) for file, _, first, second in protocols
        if roles.get(first) == "decision" and second.rsplit("::", 1)[-1].startswith("notify_")
    }
    sites = load_rows(ref, "root-call-sites", 4, required=True, key_columns=3)
    callers = set(edges)

    def operation_role(symbol):
        name = symbol.rsplit("::", 1)[-1]
        if name == "store" or name.startswith("WindowSet."):
            return "ambient"
        if symbol in roles:
            return roles[symbol]
        if name.isupper():
            return "fact"
        if name[:1].isupper():
            return "type"
        return "unknown"

    # Only distinct edges inherit the file context. Aggregated call counts
    # cannot distinguish other uses of the same operation in unrelated functions.
    def edge_role(file, symbol):
        if (file, symbol) in notices:
            return "paired"
        if symbol.endswith("_untracked") and (file, symbol.removesuffix("_untracked")) in callers:
            return "variant"
        return operation_role(symbol)

    tagged = {(file, symbol): edge_role(file, symbol) for file, symbol in edges}
    call_rows = []
    calls, relations = Counter(), Counter()
    for file, symbol, relation, count in sites:
        if relation not in {"outside", "same", "lateral"} or int(count) <= 0:
            raise ValueError("invalid root-call-sites.tsv relation or count")
        kind = operation_role(symbol)
        call_rows.append((file, symbol, kind, relation, int(count)))
        relations[relation] += int(count)
        if relation != "same":
            calls[kind] += int(count)
    if counts is not None:
        expected = dict(count_measures(counts))
        if (relations["outside"] != expected["Root call sites outside root"]
                or relations["lateral"] != expected["Root-to-root call sites"]):
            raise ValueError("root-call-sites.tsv does not reconcile with architecture counts")
    return Categories(tagged, call_rows, calls, relations, len(protocols))


def category_tables(out, head, base=None):
    if head is None:
        return
    current = Counter(head.edges.values())
    out.extend([
        "", "### Structural coupling by category", "",
        "Roles are review hints. File-level protocol and variant labels apply to edges only. "
        "Root calls use the target role.",
        "Same-feature calls are excluded from historical call totals. Forwarders (5) remain a declaration "
        "count in Architecture. Lateral calls (3) and possible protocols overlap other categories.", "",
    ])
    if base is None:
        out.extend(table(("Category", "Edges", "Root calls"), [
            (label, current[key], head.calls[key]) for key, label in LABELS.items()
        ]))
    else:
        # Reclassification of a retained edge changes its category balance but
        # must not inflate either side of the identity diff.
        added = Counter(head.edges[key] for key in head.edges.keys() - base.edges.keys())
        removed = Counter(base.edges[key] for key in base.edges.keys() - head.edges.keys())
        previous = Counter(base.edges.values())
        moved = sum(head.edges[key] != base.edges[key] for key in head.edges.keys() & base.edges.keys())
        out.extend(table(("Category", "Head edges", "Base edges", "Removed", "Added", "Edge Δ", "Root call Δ"), [
            (label, current[key], previous[key], removed[key], added[key],
             current[key] - previous[key], head.calls[key] - base.calls[key])
            for key, label in LABELS.items()
        ]))
        out.append(f"\nRetained edges with a changed role: {moved}. Deltas include reclassifications.")
    rows = []
    for label, metric in [
        ("3 · Lateral root calls", lambda c: c.relations["lateral"]),
        ("Same-feature root calls", lambda c: c.relations["same"]),
        ("Possible protocol pairs (review only)", lambda c: c.pairs),
    ]:
        row = (label, metric(head))
        if base:
            row += (metric(base), metric(head) - metric(base))
        rows.append(row)
    columns = ("Measure", "Head", "Base", "Delta") if base else ("Measure", "Count")
    heading(out, "Call context", columns, rows)


class RevisionReport(NamedTuple):
    lines: list[str]
    architecture: dict[str, int]
    inventory: dict[tuple[str, str, str], str] | None
    counts: dict[tuple[str, str], int] | None = None
    categories: Categories | None = None
    workflow: "WorkflowScan | None" = None


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout.rstrip("\n")


def revision(ref):
    return git("rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}")


def scan_tree(tree, output):
    """Run the same Rust scanner as the app fixtures against a source tree."""
    scanner = ROOT / "tools/ci/coupling-scan/Cargo.toml"
    subprocess.run(
        ["cargo", "run", "--quiet", "--locked", "--manifest-path", scanner, "--", tree, output, output],
        cwd=ROOT, check=True, stdout=sys.stderr,
    )


def scan_revision(ref, output):
    """Scan an archived revision using the records from that revision."""
    paths = ("crates/iptv-app/src", "crates/iptv-app/tests/app", "crates/iptv-runtime/src")
    with tempfile.TemporaryDirectory(prefix="patina-coupling-") as temporary:
        tree = Path(temporary)
        with subprocess.Popen(["git", "archive", ref, "--", *paths], cwd=ROOT, stdout=subprocess.PIPE) as archive:
            with tarfile.open(fileobj=archive.stdout, mode="r|") as snapshot:
                snapshot.extractall(tree, filter="data")
            if archive.wait() != 0:
                raise ValueError(f"could not read source tree at {ref}")

        legacy = tree / DATA
        if (legacy / "converted-store-needs.tsv").is_file():
            shutil.copytree(legacy, output)
        else:
            architecture = legacy.parent / "architecture.rs"
            if not architecture.is_file() or "const OWNER_PARAMETER_LIMITS:" not in architecture.read_text(encoding="utf-8"):
                output.mkdir(parents=True)
                (output / "revision.txt").write_text(f"{ref}\n", encoding="utf-8")
                return
            subprocess.run(
                [sys.executable, ROOT / "tools/ci/migrate-architecture-lists.py", architecture, output],
                cwd=ROOT, check=True, stdout=sys.stderr,
            )
        scan_tree(tree, output)
        (output / "revision.txt").write_text(f"{ref}\n", encoding="utf-8")


def report_data(ref, output):
    """Use historical records when present and scan revisions with generated crossings."""
    if load_rows(ref, "crossings", 4) is not None or load_rows(ref, "root-functions", (3, 4)) is None:
        return ref
    if ref is None:
        shutil.copytree(ROOT / DATA, output)
        scan_tree(ROOT, output)
    else:
        scan_revision(ref, output)
    return output


def load_rows(ref, name, columns, *, required=False, key_columns=None):
    """Read a sorted checked-in list or return None at revisions that predate it."""
    path = f"{DATA}/{name}.tsv"
    if ref is None or isinstance(ref, Path):
        source = ROOT / path if ref is None else ref / f"{name}.tsv"
        content = source.read_text(encoding="utf-8") if source.is_file() else None
    else:
        content = git("show", f"{ref}:{path}") if git("ls-tree", ref, "--", path) else None
    if content is None:
        if required:
            raise ValueError(f"{ref or 'working tree'} has no {name}.tsv")
        return None
    lines = content.splitlines()
    if lines != sorted(set(lines)):
        raise ValueError(f"{name}.tsv must have strictly sorted rows")
    rows = [tuple(line.split("\t")) for line in lines]
    widths = (columns,) if isinstance(columns, int) else columns
    if any(len(row) not in widths for row in rows):
        expected = " or ".join(map(str, widths))
        raise ValueError(f"{name}.tsv must have {expected} columns")
    if key_columns is not None and len({row[:key_columns] for row in rows}) != len(rows):
        raise ValueError(f"{name}.tsv must have unique keys")
    return rows


def cell(value):
    return str(value).replace("|", r"\|")


def table(headers, rows):
    return [
        "| " + " | ".join(map(cell, row)) + " |"
        for row in (headers, ["---"] * len(headers), *rows)
    ]


def heading(out, title, headers, rows):
    out.extend(["", f"### {title}", "", *table(headers, rows)])


def architecture_counts(ref):
    """Read the scanner's counts per tree and per root file, absent without a scan."""
    rows = load_rows(ref, "architecture-counts", 3, key_columns=2)
    if rows is None:
        return None
    return {(measure, scope): int(count) for measure, scope, count in rows}


def count_measures(counts):
    """Sum the reported counts into the architecture measures."""
    def total(measure, scopes=lambda scope: True):
        return sum(count for (name, scope), count in counts.items() if name == measure and scopes(scope))
    return [
        ("Owner parameters", total("owner-parameters")),
        ("Root call sites outside root", total("root-call-sites", lambda tree: tree != "root")),
        ("Root-to-root call sites", counts.get(("root-call-sites", "root"), 0)),
        ("Root public functions", total("root-public-functions")),
        ("Root forwarders", total("root-forwarders")),
        ("View runtime and settings references", total("view-runtime-settings-refs")),
        ("Ambient runtime, schedule and settings calls", total("ambient-service-calls")),
    ]


def crossing_inventory(ref):
    rows = load_rows(ref, "crossings", 4)
    if rows is None:
        return None
    by_identity = {(consumer, owner, symbol): route for consumer, owner, symbol, route in rows}
    if len(by_identity) != len(rows):
        raise ValueError("crossings.tsv contains duplicate consumer, owner and symbol identities")
    return by_identity


def playback_chooser_counts(ref):
    rows = load_rows(ref, "playback-to-chooser", 3)
    if rows is None:
        return None
    direct = {operation for part, operation, _ in rows if part == "playback"}
    root = {operation for part, operation, _ in rows if part == "playback-root"}
    if any(part not in ("playback", "playback-root") for part, _, _ in rows):
        raise ValueError("playback-to-chooser.tsv has an unknown source part")
    return (len(direct), len(root), len(direct) + len(root), len(direct | root))


def crossing_tables(out, ref, inventory):
    heading(out, "M1 routes", ("Route", "Crossings"), sorted(Counter(inventory.values()).items()))
    labels = load_rows(ref, "crossing-owner-evidence", 4, required=True)
    reviewed = Counter(consumer for consumer, owner, _, _ in labels if owner != "unresolved")
    if reviewed:
        heading(out, "Owners inherited from round one labels", ("Consumer", "Records"), sorted(reviewed.items()))
    unresolved = Counter(consumer for consumer, owner, _ in inventory if owner == "unresolved")
    if unresolved:
        heading(out, "Owner labels awaiting review", ("Consumer", "Unresolved"), sorted(unresolved.items()))
    owners = Counter(owner for _, owner, _ in inventory)
    symbols = {}
    for _, owner, symbol in inventory:
        symbols.setdefault(owner, set()).add(symbol)
    heading(out, "M2 operation reach", ("Owner", "Crossings", "Distinct operations"), [
        (owner, count, len(symbols[owner])) for owner, count in sorted(owners.items())
    ])

    screens = load_rows(ref, "screen-references", 3, required=True)
    totals = Counter()
    for screen, _, count in screens:
        totals[screen] += int(count)
    heading(out, "M3 screen reference files and overlay mentions", ("Screen or overlay", "Count"), sorted(totals.items()))

    ports = load_rows(ref, "runtime-ports", 2, required=True)
    heading(out, "M4 runtime port methods", ("Store", "Methods"), sorted(Counter(store for store, _ in ports).items()))
    accesses = Counter()
    for consumer, owner, _, _, count in load_rows(ref, "runtime-state-accesses", 5, required=True):
        accesses[consumer, owner] += int(count)
    heading(out, "M4 runtime cross-module state access", ("Consumer module", "Owner module", "Accesses"), [
        (consumer, owner, count) for (consumer, owner), count in sorted(accesses.items())
    ])

    wiring = Counter()
    for kind, _, _, count in load_rows(ref, "wiring", 4, required=True):
        wiring[kind] += int(count)
    heading(out, "M5 wiring", ("Kind", "Count"), sorted(wiring.items()))
    roots = load_rows(ref, "root-functions", (3, 4), required=True, key_columns=2)
    heading(out, "M5 root functions", ("Kind", "Count"), sorted(Counter(row[2] for row in roots).items()))
    entry_evidence = [row for row in roots if len(row) == 4 and row[3] != "-"]
    if entry_evidence:
        heading(out, "M5 root caller evidence", ("File", "Function", "Kind", "Reason"), entry_evidence)

    tests = load_rows(ref, "test-tiers", 3, required=True)
    heading(out, "M6 test tiers", ("Tier", "Tests"), sorted(Counter(tier for tier, _, _ in tests).items()))

    # Counted by the scan and not checked in: every change to the app would edit it.
    size = load_rows(ref, "app-size", 2)
    if size is not None:
        heading(out, "M7 non-test app source lines", ("Tree", "Lines"), [
            *size, ("Total", sum(int(lines) for _, lines in size))
        ])


def crossing_changes(out, head, base):
    if head is None or base is None:
        return
    added = head.keys() - base.keys()
    missing = base.keys() - head.keys()
    changed_route = {record for record in head.keys() & base.keys() if head[record] != base[record]}
    heading(out, "Crossing changes", ("Change", "Count"), [
        ("Added identities", len(added)),
        ("Removed identities", len(missing)),
        ("Same identity, different evidence route", len(changed_route)),
    ])


def architecture_changes(out, head, base):
    rows = []
    for measure in dict.fromkeys([*head, *base]):
        current, previous = head.get(measure), base.get(measure)
        delta = "—"
        if current is not None and previous is not None:
            difference = current - previous
            delta = f"{difference:+d}" if difference else "0"
        rows.append((
            measure,
            "—" if current is None else current,
            "—" if previous is None else previous,
            delta,
        ))
    heading(out, "Architecture", ("Measure", "Head", "Merge base", "Delta"), rows)


def pair_budgets(out, ref):
    rows = load_rows(ref, "round-two-pair-budgets", 6, key_columns=2)
    if rows is None:
        return
    changes = load_rows(ref, "round-two-pair-changes", 6, required=True, key_columns=5)
    heading(out, "Gate 0 pair budgets", ("A", "B", "A to B start", "A to B cap", "B to A start", "B to A cap"), [
        (left, right, forward, cap_forward, reverse, cap_reverse)
        for left, right, forward, reverse, cap_forward, cap_reverse in rows
    ])
    heading(out, "Named budget entries", ("Consumer", "Owner", "Step", "Action", "Operation", "Reason"), changes)


class WorkflowScan(NamedTuple):
    """The functions that command two or more other features, from one scan."""
    sites: dict[tuple[str, str], tuple[frozenset[str], str]]
    unmapped: list[str]
    registry: dict[tuple[str, str], tuple[str, str, str]]


def workflow_scan(ref):
    """Read a scan's workflow sites and the registry. None when the revision has no scan."""
    rows = load_rows(ref, "workflow-sites", 4, key_columns=2)
    if rows is None:
        return None
    unmapped = [row[0] for row in load_rows(ref, "workflow-sites-unmapped", 1) or []]
    registry = {
        (file, function): (kind, workflow, reason)
        for file, function, kind, workflow, reason in load_rows(ref, "operation-owners", 5, key_columns=2) or []
    }
    return WorkflowScan(
        {(file, function): (frozenset(features.split(",")), steps) for file, function, features, steps in rows},
        unmapped,
        registry,
    )


def new_workflow_sites(head, base):
    """Functions that command a feature they did not command at the merge base.

    A function that is a registered owner or leave is exempt. So is one that only
    moved to another file with the same features. No count is kept: a gate that
    counted was deleted for conflicting on nearly every PR.
    """
    moved = {}
    if base is not None:
        for (_, function), (features, _) in base.sites.items():
            moved.setdefault(function, set()).add(features)
    flagged = []
    for key, (features, steps) in sorted(head.sites.items()):
        if key in head.registry:
            continue
        before = base.sites.get(key, (frozenset(), ""))[0] if base is not None else frozenset()
        grown = features - before
        if not grown or features in moved.get(key[1], ()):
            continue
        flagged.append((*key, ", ".join(sorted(features)), ", ".join(sorted(grown)), steps.replace(";", " → ")))
    return flagged


def workflow_section(out, head, base):
    """First section of the summary: the functions this PR newly makes workflow sites."""
    out.extend(["", "### Workflow sites", ""])
    if head is None:
        out.append("No workflow scan for the head revision, so this section is empty.")
        return
    if head.unmapped:
        # Never drop a file quietly: a file with no feature cannot be checked.
        raise ValueError(
            "source files with no feature in architecture-data/feature-map.tsv: " + ", ".join(head.unmapped)
        )
    if base is None:
        out.append("No workflow scan for the merge base, so nothing can be called new.")
        return
    flagged = new_workflow_sites(head, base)
    if not flagged:
        out.append("No function newly commands two or more other features outside the registry.")
        return
    out.extend([
        "Each function below newly commands two or more other features on one path and is not in "
        "`operation-owners.tsv`. Answer each in the PR body, under `Workflow sites`: "
        "`owner: <workflow>` (the function runs the sequence; add its row), `leave: <reason>` "
        "(callers run different steps under different conditions; add its row), or `fix: <what>`.",
        "",
        *table(("File", "Function", "Commands", "New", "Steps in order"), flagged),
    ])


def render(ref, label, *, required=False):
    out = [f"## {label}", ""]
    needs = load_rows(ref, "converted-store-needs", 3, required=required, key_columns=2)
    if needs is None:
        return RevisionReport(out + ["This revision predates the architecture data files."], {}, None)
    stores = load_rows(ref, "store-owners", 1)
    if stores is None:
        stores = load_rows(ref, "converted-stores", 4, required=True, key_columns=1)
    edges = load_rows(ref, "store-root-operation-edges", 2, required=True)
    lateral = load_rows(ref, "cross-screen-imports", 2, required=True)
    windows = load_rows(ref, "window-stores-outside-shell-and-root", 1, required=True)
    counts = architecture_counts(ref)
    inventory = crossing_inventory(ref)
    classified = categories(ref, edges, counts)
    consumers = Counter({name: 0 for name, *_ in stores})
    if inventory is None:
        consumers.update(consumer for consumer, _, _ in needs)
        owners = Counter(owner for _, _, owner in needs)
        pairs = Counter((consumer, owner) for consumer, _, owner in needs)
        out.append("Needs use the round-one inventory until the crossings scanner supplies the round-two baseline.")
    else:
        consumers.update(consumer for consumer, _, _ in inventory)
        owners = Counter(owner for _, owner, _ in inventory)
        pairs = Counter((consumer, owner) for consumer, owner, _ in inventory)
        out.append("The scanner reports source dependencies for review.")
    architecture = [
        ("Converted stores", len(stores)),
        ("Checked-in needs" if inventory is None else "Scanned crossings",
         len(needs) if inventory is None else len(inventory)),
        ("Files outside shell, root and stores that name WindowStores", len(windows)),
        ("Store and root operation edges", len(edges)),
        ("Lateral import pairs", len(lateral)),
    ]
    if counts is None:
        # Only a fresh scan counts; the checked-in limits of older revisions are not read.
        out.append("Architecture counts are not available without a scan of this revision.")
    else:
        architecture.extend(count_measures(counts))
    heading(out, "Architecture", ("Measure", "Count"), architecture)
    category_tables(out, classified)
    heading(out, "Needs by consumer", ("Consumer", "Needs"), sorted(consumers.items()))
    heading(out, "Needs by owner", ("Owner", "Needs"), sorted(owners.items()))
    directions = {tuple(sorted(pair)) for pair in pairs}
    heading(out, "Needs in both directions", ("A", "B", "A to B", "B to A"), [
        (left, right, pairs[left, right], pairs[right, left] if left != right else "—")
        for left, right in sorted(directions)
    ])
    if inventory is not None:
        crossing_tables(out, ref, inventory)
    pair_budgets(out, ref)
    playback_chooser = playback_chooser_counts(ref)
    if playback_chooser is not None:
        heading(out, "Playback operations on chooser", ("Playback files", "Playback root files", "Sum", "Distinct"), [
            playback_chooser,
        ])
    return RevisionReport(out, dict(architecture), inventory, counts, classified, workflow_scan(ref))


def scenario_timings(directory):
    """Read the head host lane's existing per-scenario elapsed milliseconds."""
    if not directory.is_dir():
        raise ValueError(f"scenario timings directory does not exist: {directory}")
    return [
        (path.stem, int(path.read_text(encoding="utf-8")))
        for path in sorted(directory.glob("*.txt"))
    ]


def record_details(output, report):
    appendix = report.lines
    if report.categories:
        (output / "operation-categories.tsv").write_text(
            "".join(f"{file}\t{symbol}\t{kind}\n" for (file, symbol), kind in report.categories.edges.items()),
            encoding="utf-8",
        )
        (output / "root-call-categories.tsv").write_text(
            "".join("\t".join(map(str, row)) + "\n" for row in report.categories.call_rows),
            encoding="utf-8",
        )
    record_file = output / "crossings.tsv"
    if record_file.is_file():
        appendix.extend([
            "", "### Crossing records", "", "```tsv",
            "consumer\towner\toperation\troute", record_file.read_text(encoding="utf-8").rstrip("\n"),
            "```",
        ])


def count_changes(out, head, base):
    """List each tree or root file whose count changed."""
    if head is None or base is None:
        out.extend(["", "Architecture counts are not available for both revisions."])
        return
    rows = []
    for key in sorted(head.keys() | base.keys()):
        current, previous = head.get(key, 0), base.get(key, 0)
        if current != previous:
            rows.append((*key, current, previous, f"{current - previous:+d}"))
    if rows:
        heading(out, "Architecture count changes", ("Measure", "Tree or file", "Head", "Merge base", "Delta"), rows)


def compare(head, base, head_label, base_label):
    parts = [f"## {head_label} · {base_label}"]
    workflow_section(parts, head.workflow, base.workflow)
    crossing_changes(parts, head.inventory, base.inventory)
    architecture_changes(parts, head.architecture, base.architecture)
    count_changes(parts, head.counts, base.counts)
    if head.categories and base.categories:
        category_tables(parts, head.categories, base.categories)
    elif head.categories or base.categories:
        parts.extend(["", "Category deltas need fresh scans on both revisions."])
    for label, report in ((head_label, head), (base_label, base)):
        parts.extend(["", f"<details><summary>{label} details</summary>", "", *report.lines[2:], "", "</details>"])
    return parts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--head", help="head revision (default: working tree)")
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--base", help="base revision to compare with head")
    comparison.add_argument("--merge-base", help="the already resolved merge base")
    parser.add_argument("--base-data", type=Path, help="lists migrated from a merge base that predates the TSV files")
    parser.add_argument("--head-data", type=Path, help="lists migrated from a head that predates the TSV files")
    parser.add_argument("--scan-output", type=Path, help="write fresh head and merge-base inventories to this directory")
    parser.add_argument("--scenario-timings", type=Path, help="head host lane's app-scenario-timings directory")
    args = parser.parse_args()
    if args.base_data and not (args.base or args.merge_base):
        parser.error("--base-data requires --base or --merge-base")
    if args.head_data and not args.head:
        parser.error("--head-data requires --head")
    if args.scan_output and (not args.head or not (args.base or args.merge_base) or args.head_data or args.base_data):
        parser.error("--scan-output requires head and base revisions without explicit data directories")
    try:
        with tempfile.TemporaryDirectory(prefix="patina-report-") as temporary:
            head = revision(args.head) if args.head else None
            base = revision(args.merge_base) if args.merge_base else None
            if args.base:
                base = git("merge-base", head or revision("HEAD"), revision(args.base))
            if args.scan_output:
                output = args.scan_output.resolve()
                args.head_data = output / "head"
                args.base_data = output / "base"
                scan_revision(head, args.head_data)
                scan_revision(base, args.base_data)
            head_data = args.head_data or report_data(head, Path(temporary) / "head")
            head_label = f"Head ({head[:12]})" if head else "Working tree"
            head_report = render(head_data, head_label, required=True)
            if args.scenario_timings:
                timings = scenario_timings(args.scenario_timings)
                heading(head_report.lines, "Head scenario timings", ("Scenarios", "Sum (seconds)"), [
                    (len(timings), f"{sum(ms for _, ms in timings) / 1000:.3f}")
                ])
            parts = head_report.lines
            if base:
                base_label = f"Merge base ({base[:12]})"
                base_data = args.base_data or report_data(base, Path(temporary) / "base")
                base_report = render(base_data, base_label, required=False)
                if args.scan_output:
                    record_details(args.head_data, head_report)
                    record_details(args.base_data, base_report)
                parts = compare(head_report, base_report, head_label, base_label)
            print("\n".join(parts))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"coupling report: {error}\n")


if __name__ == "__main__":
    main()
