#!/usr/bin/env python3
"""Exercise the report with synthetic lists in a real two-commit Git history."""
from collections import Counter
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("coupling_report", Path(__file__).with_name("coupling-report.py"))
REPORT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(REPORT)


class CouplingReportTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        root_patch = patch.object(REPORT, "ROOT", root)
        root_patch.start()
        self.addCleanup(root_patch.stop)
        REPORT.git("init", "--quiet")
        REPORT.git("config", "user.name", "Synthetic")
        REPORT.git("config", "user.email", "synthetic@example.test")
        self.base = self.commit("before data")
        self.data = root / REPORT.DATA
        self.data.mkdir(parents=True)

    def commit(self, message):
        REPORT.git("add", ".")
        REPORT.git("commit", "--quiet", "--allow-empty", "-m", message)
        return REPORT.revision("HEAD")

    def rows(self, name, content):
        (self.data / f"{name}.tsv").write_text(content, encoding="utf-8")

    def test_tables_use_checked_in_revision_and_expose_bootstrap_base(self):
        self.rows("converted-store-needs", "a\tfind\tb\nb\tread\ta\n")
        self.rows("converted-stores", "a\tstores/a.rs\t\t\nb\tstores/b.rs\t\t\n")
        self.rows("store-root-operation-edges", "stores/a.rs\troot::find\n")
        self.rows("cross-screen-imports", "")
        self.rows("window-stores-outside-shell-and-root", "")
        head = self.commit("with data")
        self.rows("converted-store-needs", "")
        report = "\n".join(REPORT.render(head, "Head").lines)
        self.assertIn("| Checked-in needs | 2 |", report)
        self.assertIn("| a | b | 1 | 1 |", report)
        self.assertIn("Architecture counts are not available without a scan", report)
        self.assertNotIn("| Root forwarders |", report)
        self.assertIn("predates the architecture data files", "\n".join(REPORT.render(self.base, "Base").lines))
        self.assertEqual(REPORT.git("merge-base", head, self.base), self.base)

    def test_scanned_counts_replace_the_checked_in_limits(self):
        self.rows("converted-store-needs", "a\tfind\tb\n")
        self.rows("converted-stores", "a\tstores/a.rs\t\t\n")
        self.rows("store-root-operation-edges", "")
        self.rows("cross-screen-imports", "")
        self.rows("window-stores-outside-shell-and-root", "")
        # An older revision's limits are ignored, so a malformed one cannot fail the report.
        self.rows("root-call-site-limits", "not\ta\tlimit\n")
        self.rows("architecture-counts", (
            "ambient-service-calls\tplayback\t2\n"
            "ambient-service-calls\troot\t3\n"
            "owner-parameters\tguide\t4\n"
            "root-call-sites\tcrate\t1\n"
            "root-call-sites\troot\t2\n"
            "root-forwarders\troot/a.rs\t2\n"
            "root-public-functions\troot/a.rs\t5\n"
            "view-runtime-settings-refs\tguide\t6\n"
        ))
        report = REPORT.render(self.data, "Head")
        text = "\n".join(report.lines)
        self.assertIn("| Owner parameters | 4 |", text)
        self.assertIn("| Root call sites outside root | 1 |", text)
        self.assertIn("| Root-to-root call sites | 2 |", text)
        self.assertIn("| Root public functions | 5 |", text)
        self.assertIn("| Root forwarders | 2 |", text)
        self.assertIn("| View runtime and settings references | 6 |", text)
        self.assertIn("| Ambient runtime, schedule and settings calls | 5 |", text)
        self.assertEqual(report.counts[("root-call-sites", "root")], 2)

        base = report._replace(counts={**report.counts, ("root-call-sites", "crate"): 0, ("owner-parameters", "kit"): 1})
        lines = "\n".join(REPORT.compare(report, base, "Head", "Base"))
        self.assertIn("### Architecture count changes", lines)
        self.assertIn("| root-call-sites | crate | 1 | 0 | +1 |", lines)
        self.assertIn("| owner-parameters | kit | 0 | 1 | -1 |", lines)
        self.assertNotIn("| root-call-sites | root |", lines)
        unscanned = "\n".join(REPORT.compare(report, base._replace(counts=None), "Head", "Base"))
        self.assertIn("Architecture counts are not available for both revisions.", unscanned)
        self.assertNotIn("### Architecture count changes", unscanned)

    def test_missing_and_malformed_lists(self):
        self.assertIsNone(REPORT.load_rows(self.base, "missing", 2))
        with self.assertRaisesRegex(ValueError, "has no converted-store-needs.tsv"):
            REPORT.render(self.base, "Head", required=True)
        self.rows("explicit", "a\t1\n")
        self.assertEqual(REPORT.load_rows(self.data, "explicit", 2), [("a", "1")])
        with self.assertRaisesRegex(ValueError, "has no missing.tsv"):
            REPORT.load_rows(self.base, "missing", 2, required=True)
        self.rows("bad", "b\t1\na\t2\n")
        with self.assertRaisesRegex(ValueError, "strictly sorted"):
            REPORT.load_rows(None, "bad", 2)
        self.rows("bad", "a\t1\na\t2\n")
        with self.assertRaisesRegex(ValueError, "unique keys"):
            REPORT.load_rows(None, "bad", 2, key_columns=1)
        self.rows("bad", "a\n")
        with self.assertRaisesRegex(ValueError, "2 columns"):
            REPORT.load_rows(None, "bad", 2)

    def test_scanner_receives_committed_source_and_lists_from_each_revision(self):
        for name in ("iptv-app", "iptv-runtime"):
            source = self.data.parents[3] / name / "src"
            source.mkdir(parents=True)
            (source / "lib.rs").write_text("// base\n", encoding="utf-8")
        app_source = self.data.parents[2] / "src/lib.rs"
        self.rows("converted-store-needs", "a\told\tb\n")
        base = self.commit("base source and lists")
        app_source.write_text("// head\n", encoding="utf-8")
        self.rows("converted-store-needs", "a\tnew\tb\n")
        self.rows("root-caller-ledger", "reviewed in head\n")
        head = self.commit("head source and lists")
        app_source.write_text("// dirty\n", encoding="utf-8")

        seen = []

        def scan(args, **_kwargs):
            self.assertEqual(args[:4], ["cargo", "run", "--quiet", "--locked"])
            tree, data, output = args[-3:]
            self.assertEqual(data, output)
            source = tree / "crates/iptv-app/src/lib.rs"
            needs = data / "converted-store-needs.tsv"
            ledger = tree / REPORT.DATA / "root-caller-ledger.tsv"
            seen.append((
                source.read_text(encoding="utf-8"),
                needs.read_text(encoding="utf-8"),
                ledger.read_text(encoding="utf-8") if ledger.exists() else None,
            ))

        with tempfile.TemporaryDirectory() as temporary, patch.object(REPORT.subprocess, "run", side_effect=scan):
            for ref, side in ((base, "base"), (head, "head")):
                output = Path(temporary) / side
                REPORT.scan_revision(ref, output)
                self.assertEqual((output / "revision.txt").read_text(encoding="utf-8").strip(), ref)
        self.assertEqual(seen, [
            ("// base\n", "a\told\tb\n", None),
            ("// head\n", "a\tnew\tb\n", "reviewed in head\n"),
        ])

    def test_deleted_crossing_snapshot_triggers_a_scan(self):
        self.rows("root-functions", "root/a.rs\tread\tforwarder\n")
        self.rows("crossings", "a\tb\tread\tcommand\n")
        base = self.commit("checked-in crossings")
        (self.data / "crossings.tsv").unlink()
        head = self.commit("generated crossings")
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "scan"
            with patch.object(REPORT, "scan_revision") as scan:
                self.assertEqual(REPORT.report_data(base, output), base)
                scan.assert_not_called()
                self.assertEqual(REPORT.report_data(head, output), output)
                scan.assert_called_once_with(head, output)
            with patch.object(REPORT, "scan_tree") as scan:
                self.assertEqual(REPORT.report_data(None, output), output)
                self.assertTrue((output / "root-functions.tsv").is_file())
                scan.assert_called_once_with(REPORT.ROOT, output)

    def test_head_scenario_timings_use_existing_host_artifacts(self):
        self.rows("ignored", "not a timing")
        (self.data / "vod-empty.txt").write_text("250\n", encoding="utf-8")
        (self.data / "vod-loaded.txt").write_text("320\n", encoding="utf-8")
        self.assertEqual(REPORT.scenario_timings(self.data), [("vod-empty", 250), ("vod-loaded", 320)])

    def test_crossings_use_operation_identity_and_summarize_measure_rows(self):
        data = {
            "crossings": "guide\tplayer\tplaying\tfact\nplayer\tguide\tfocus\tmethod\n",
            "crossing-owner-evidence": "guide\tplayer\tplaying\tGuideHooks::playing\n",
            "screen-references": "Overlay::Guide\tshell/app.rs\t3\n",
            "runtime-ports": "guide\tload\n",
            "runtime-state-accesses": "opening\tcatalog\tcatalog\topening.rs::read\t2\n",
            "wiring": "effect\tshell/app.rs\tcompose\t2\n",
            "root-functions": "root/player.rs\tpause\tforwarder\n",
            "test-tiers": "scenario\ttests/app/guide.rs\topen_guide\n",
            "app-size": "guide\t100\nshell\t200\n",
        }
        for name, rows in data.items():
            self.rows(name, rows)
        out = []
        head = REPORT.crossing_inventory(None)
        REPORT.crossing_tables(out, None, head)
        report = "\n".join(out)
        self.assertIn("| Overlay::Guide | 3 |", report)
        self.assertIn("Owners inherited from round one labels", report)
        self.assertIn("| opening | catalog | 2 |", report)
        self.assertIn("| Total | 300 |", report)
        self.assertIn("| forwarder | 1 |", report)
        self.assertNotIn("M5 root caller evidence", report)

        self.rows("root-functions", (
            "root/player.rs\tpause\tentry-point\tMay run after window close.\n"
            "root/player.rs\tresume\tfeature-operation\t-\n"
        ))
        reviewed = []
        REPORT.crossing_tables(reviewed, None, head)
        report = "\n".join(reviewed)
        self.assertIn("| entry-point | 1 |", report)
        self.assertIn("| feature-operation | 1 |", report)
        self.assertIn("| root/player.rs | pause | entry-point | May run after window close. |", report)
        self.assertNotIn("| root/player.rs | resume |", report)

        # Only a fresh scan has the source sizes.
        (self.data / "app-size.tsv").unlink()
        unscanned = []
        REPORT.crossing_tables(unscanned, None, head)
        self.assertIn("### M6 test tiers", unscanned)
        self.assertNotIn("### M7 non-test app source lines", unscanned)

        base = {("guide", "player", "playing"): "method", ("guide", "player", "old"): "method"}
        REPORT.crossing_changes(out, head, base)
        report = "\n".join(out)
        self.assertIn("| Same identity, different evidence route | 1 |", report)
        self.assertIn("| Added identities | 1 |", report)
        self.assertIn("| Removed identities | 1 |", report)

    def test_two_routes_cannot_duplicate_a_crossing_identity(self):
        self.rows("crossings", "guide\tplayer\tpause\tcallback\nguide\tplayer\tpause\tmethod\n")
        with self.assertRaisesRegex(ValueError, "duplicate"):
            REPORT.crossing_inventory(None)

    def test_comparison_leads_with_changes_and_folds_each_revision(self):
        edge = ("guide", "player", "playing")
        head = REPORT.RevisionReport(
            ["## Head", "", "head metrics and records"],
            {"Root functions": 3, "Ports": 2, "Owners": 7, "Head only": 0},
            {edge: "fact"},
        )
        base = REPORT.RevisionReport(
            ["## Merge base", "", "base metrics and records"],
            {"Root functions": 4, "Ports": 2, "Owners": 5, "Base only": 1},
            {edge: "method"},
        )
        lines = REPORT.compare(head, base, "Head (123)", "Merge base (456)")
        # The workflow sites lead (here with no scan), then the changes.
        self.assertEqual(lines[2], "### Workflow sites")
        self.assertLess(lines.index("### Workflow sites"), lines.index("### Crossing changes"))
        self.assertLess(lines.index("### Architecture"), lines.index("<details><summary>Head (123) details</summary>"))
        report = "\n".join(lines)
        self.assertIn("| Same identity, different evidence route | 1 |", report)
        self.assertIn("| Root functions | 3 | 4 | -1 |", report)
        self.assertIn("| Ports | 2 | 2 | 0 |", report)
        self.assertIn("| Owners | 7 | 5 | +2 |", report)
        self.assertIn("| Head only | 0 | — | — |", report)
        self.assertIn("| Base only | — | 1 | — |", report)
        self.assertIn("<details><summary>Head (123) details</summary>\n\nhead metrics and records\n\n</details>", report)
        self.assertIn("<details><summary>Merge base (456) details</summary>\n\nbase metrics and records\n\n</details>", report)

    def test_playback_to_chooser_keeps_file_parts_and_deduplicates_operations(self):
        self.rows("playback-to-chooser", """playback\tclose\tplayback/pip.rs
playback\topen\tplayback/player_keys.rs
playback-root\tclose\troot/panels.rs
playback-root\tclose\troot/play_bar.rs
playback-root\topen\troot/play_bar.rs
playback-root\topen_more\troot/play_bar.rs
""")
        self.assertEqual(REPORT.playback_chooser_counts(None), (2, 3, 5, 3))

    def test_pilot_inventory_categories_from_synthetic_source(self):
        # Two versions of the same policy experiment. The names differ from the
        # real feature to keep this fixture independent of Git and product code.
        tree = REPORT.ROOT
        (tree / "crates/iptv-runtime/src").mkdir(parents=True)
        src = tree / "crates/iptv-app/src"
        for folder in ("stores", "root", "playback"):
            (src / folder).mkdir(parents=True)
        self.rows("converted-stores", "")
        self.rows("converted-store-needs", "")
        (src / "stores/output.rs").write_text("""
            impl OutputStore {
                pub fn action_blocked(&self) -> bool { self.notices().notify(Warning); true }
            }
        """, encoding="utf-8")
        policy = src / "root/output.rs"
        # File-to-operation identities, as in store-root-operation-edges.tsv.
        # A site used twice in the same file still only adds one edge.
        def scan(api, consumers):
            policy.write_text(api, encoding="utf-8")
            edges = []
            for file, names in consumers.items():
                calls = []
                for name in names.split():
                    edges.append((file, f"root::output::{name}"))
                    if name[0].islower():
                        calls.append(f"crate::root::output::{name}(ui);")
                (src / file).write_text("fn route() {" + "".join(calls) + "}", encoding="utf-8")
            with patch.object(REPORT, "ROOT", Path(__file__).resolve().parents[2]):
                REPORT.scan_tree(tree, self.data)
            return REPORT.categories(self.data, edges, REPORT.architecture_counts(self.data))

        routes = ("playback/open.rs", "playback/start.rs", "root/tune.rs", "root/jobs.rs", "root/games.rs")
        base = scan("""
            pub fn is_active(ui: Owner) -> bool { true }
            pub fn is_pending(ui: Owner) -> bool { false }
            pub fn action_blocked(ui: Owner) -> bool { store(ui).action_blocked() }
        """, {
            **dict.fromkeys(routes, "action_blocked"),
            "playback/open.rs": "is_active is_pending action_blocked",
            "playback/tiles.rs": "is_pending action_blocked",
            "playback/window.rs": "is_active is_pending",
        })
        query = "pub fn output_restriction(ui: Owner) -> Option<Rule> { None }"
        pilot = scan(query + """
            pub fn output_restriction_untracked(ui: Owner) -> Option<Rule> { output_restriction(ui) }
            pub fn notify_refusal(ui: Owner) {}
        """, {
            **dict.fromkeys(routes, "output_restriction_untracked notify_refusal"),
            "root/games.rs": "output_restriction_untracked notify_refusal Rule",
            "playback/tiles.rs": "output_restriction",
            "playback/window.rs": "output_restriction output_restriction_untracked",
        })
        revised = scan(query + "pub fn refuse_action(ui: Owner) -> bool { false }", {
            **dict.fromkeys(routes, "refuse_action"),
            "playback/open.rs": "output_restriction refuse_action",
            "playback/tiles.rs": "output_restriction",
            "playback/window.rs": "output_restriction",
        })
        self.assertEqual(Counter(base.edges.values()), {"fact": 5, "guard": 6})
        self.assertEqual(Counter(pilot.edges.values()),
                         {"decision": 7, "paired": 5, "type": 1, "variant": 1})
        self.assertEqual(Counter(revised.edges.values()), {"decision": 3, "command": 5})
        self.assertEqual([report.relations["lateral"] for report in (base, pilot, revised)], [3, 6, 3])
        out = []
        REPORT.category_tables(out, pilot, base)
        self.assertIn("| 2 · Query then notice | 5 | 0 | 0 | 5 | 5 | 0 |", out)
        self.assertIn("| 1 · Fact | 0 | 5 | 5 | 0 | -5 | -5 |", out)

    def test_paired_edge_does_not_relabel_standalone_calls_in_another_function(self):
        self.rows("operation-roles", "root::a::can_open\tdecision\nroot::a::notify_failure\tcommand\n")
        self.rows("protocol-candidates", "root/b.rs\topen\troot::a::can_open\troot::a::notify_failure\n")
        self.rows("root-call-sites", "root/b.rs\troot::a::can_open\tlateral\t1\n"
                  "root/b.rs\troot::a::notify_failure\tlateral\t2\n")
        edges = [("root/b.rs", "root::a::can_open"), ("root/b.rs", "root::a::notify_failure")]
        report = REPORT.categories(self.data, edges, None)
        self.assertEqual(report.edges[edges[1]], "paired")
        self.assertEqual(report.calls, {"decision": 1, "command": 2})
        out = []
        REPORT.category_tables(out, report)
        self.assertIn("| Measure | Count |", out)
        self.assertIn("| 3 · Lateral root calls | 3 |", out)

    def test_category_totals_do_not_double_count_or_disguise_reclassifications(self):
        self.rows("operation-roles", "root::a::status\tfact\n")
        self.rows("protocol-candidates", "")
        self.rows("root-call-sites", "root/a.rs\troot::a::status\tsame\t1\n"
                  "root/b.rs\troot::a::status\tlateral\t2\n")
        edge = ("root/b.rs", "root::a::status")
        base = REPORT.categories(self.data, [edge], {("root-call-sites", "root"): 2})
        self.rows("operation-roles", "root::a::status\tdecision\n")
        head = REPORT.categories(self.data, [edge], None)
        out = []
        REPORT.category_tables(out, head, base)
        self.assertIn("| 7 · Decision | 1 | 0 | 0 | 0 | 1 | 2 |", out)
        self.assertIn("Retained edges with a changed role: 1", "\n".join(out))
        with self.assertRaisesRegex(ValueError, "does not reconcile"):
            REPORT.categories(self.data, [edge], {})

    def scan(self, sites, registry=(), unmapped=()):
        return REPORT.WorkflowScan(
            {(file, function): (frozenset(features.split(",")), steps) for file, function, features, steps in sites},
            list(unmapped),
            {(file, function): (kind, "workflow", "reason") for file, function, kind in registry},
        )

    @staticmethod
    def revision(workflow):
        return REPORT.RevisionReport(["", ""], {}, {}, None, None, workflow)

    def test_workflow_sites_list_only_functions_that_newly_command_more_features(self):
        base = self.scan([
            ("root/a.rs", "same", "b,c", "b::x;c::y"),
            ("root/a.rs", "grows", "b,c", "b::x;c::y"),
            ("root/a.rs", "moves", "b,c", "b::x;c::y"),
        ])
        head = self.scan(
            [
                ("root/a.rs", "same", "b,c", "b::x;c::y"),
                ("root/a.rs", "grows", "b,c,d", "b::x;c::y;d::z"),
                ("root/m.rs", "moves", "b,c", "b::x;c::y"),
                ("root/a.rs", "fresh", "b,c", "b::x;c::y"),
                ("root/a.rs", "owner", "b,c", "b::x;c::y"),
                ("root/a.rs", "leave", "b,c", "b::x;c::y"),
            ],
            registry=[("root/a.rs", "owner", "owner"), ("root/a.rs", "leave", "leave")],
        )
        flagged = REPORT.new_workflow_sites(head, base)
        self.assertEqual(
            [(file, function, new) for file, function, _, new, _ in flagged],
            [("root/a.rs", "fresh", "b, c"), ("root/a.rs", "grows", "d")],
        )
        # A function that stopped commanding something is not new.
        self.assertEqual(REPORT.new_workflow_sites(base, head), [])

    def test_workflow_sites_lead_the_comparison_and_never_count(self):
        base = self.scan([])
        head = self.scan([("root/a.rs", "fresh", "b,c", "b::x;c::y")])
        text = REPORT.compare(self.revision(head), self.revision(base), "Head", "Base")
        joined = "\n".join(text)
        self.assertEqual(text[0], "## Head · Base")
        self.assertLess(joined.index("### Workflow sites"), joined.index("### Crossing changes"))
        self.assertIn("| root/a.rs | fresh | b, c | b, c | b::x → c::y |", joined)
        self.assertIn("Answer each in the PR body", joined)
        quiet = "\n".join(REPORT.compare(self.revision(base), self.revision(base), "Head", "Base"))
        self.assertIn("No function newly commands two or more other features", quiet)

    def test_a_head_file_without_a_feature_fails_loudly_and_a_base_one_does_not(self):
        clean = self.scan([])
        unmapped = self.scan([], unmapped=["newtree/x.rs"])
        with self.assertRaisesRegex(ValueError, "newtree/x.rs"):
            REPORT.compare(self.revision(unmapped), self.revision(clean), "Head", "Base")
        REPORT.compare(self.revision(clean), self.revision(unmapped), "Head", "Base")

    def test_the_scan_files_are_read_with_the_registry_keyed_by_file_and_function(self):
        self.rows("workflow-sites", "root/a.rs\tgo\tb,c\tb::x;c::y\n")
        self.rows("workflow-sites-unmapped", "")
        self.rows("operation-owners", "root/a.rs\tgo\towner\tGo\tRuns the steps in one order.\n")
        scan = REPORT.workflow_scan(self.data)
        self.assertEqual(scan.sites[("root/a.rs", "go")][0], frozenset({"b", "c"}))
        self.assertEqual(scan.registry[("root/a.rs", "go")][0], "owner")
        self.assertEqual(REPORT.new_workflow_sites(scan, REPORT.WorkflowScan({}, [], {})), [])
        (self.data / "workflow-sites.tsv").unlink()
        self.assertIsNone(REPORT.workflow_scan(self.data))

    def test_invalid_revision_fails_instead_of_looking_like_missing_data(self):
        with self.assertRaises(subprocess.CalledProcessError):
            REPORT.revision("missing-revision")


if __name__ == "__main__":
    unittest.main()
