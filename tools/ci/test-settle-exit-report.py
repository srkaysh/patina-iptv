#!/usr/bin/env python3
"""Synthetic tests for the settle-exit report."""
import importlib.util
import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("settle_exit_report", Path(__file__).with_name("settle-exit-report.py"))
report = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(report)


def row(scenario, action, exit_name):
    return {"section": "settle", "scenario": scenario, "action": action, "exit": exit_name}


def write(directory, name, rows):
    Path(directory, name).write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")


class SettleExitReport(unittest.TestCase):
    def run_report(self, directory, *extra):
        out = io.StringIO()
        with redirect_stdout(out):
            code = report.main([directory, *extra])
        return code, out.getvalue()

    def test_counts_per_exit_action_and_scenario_across_files(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", [row("a", "press", "idle"), row("a", "press", "quiet"), row("b", "back", "limit")])
            write(d, "2.jsonl", [row("a", "press", "quiet"), row("c", "press_key", "undetermined")])
            code, text = self.run_report(d, "--json")
            self.assertEqual(code, 0)
            data = json.loads(text)
            self.assertEqual(data["total"], {"idle": 1, "quiet": 2, "limit": 1, "undetermined": 1})
            self.assertEqual(data["actions"]["press"], {"idle": 1, "quiet": 2, "limit": 0, "undetermined": 0})
            self.assertEqual(data["scenarios"]["a"]["quiet"], 2)
            self.assertEqual(data["scenarios"]["b"]["limit"], 1)

    def test_busy_after_counts_probe_answers_by_exit_and_scenario(self):
        busy = dict(row("a", "press", "idle"), probe_busy=True)
        rows = [busy, busy, dict(row("b", "press", "quiet"), probe_busy=True), dict(row("a", "back", "idle"), probe_busy=False)]
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", rows)
            _, text = self.run_report(d, "--json")
            data = json.loads(text)
            self.assertEqual(data["busy_after"], {"idle": 2, "quiet": 1, "limit": 0, "undetermined": 0})
            self.assertEqual(data["scenarios"]["a"]["busy_after"], 2)
            self.assertEqual(data["total"]["idle"], 3)
            _, table = self.run_report(d)
            self.assertIn("| idle | 3 | 75.00% | 2 |", table)

    def test_unanswered_probes_are_counted_apart_from_answered_busy_ones(self):
        lost = dict(row("a", "press", "quiet"), probe_busy=None, probe_unanswered=True)
        rows = [lost, lost, dict(row("b", "press", "idle"), probe_busy=True, probe_unanswered=False), row("b", "back", "idle")]
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", rows)
            _, text = self.run_report(d, "--json")
            data = json.loads(text)
            self.assertEqual(data["unanswered"], {"idle": 0, "quiet": 2, "limit": 0, "undetermined": 0})
            self.assertEqual(data["busy_after"], {"idle": 1, "quiet": 0, "limit": 0, "undetermined": 0})
            self.assertEqual(data["scenarios"]["a"]["unanswered"], 2)
            self.assertEqual(data["scenarios"]["b"]["unanswered"], 0)
            _, table = self.run_report(d)
            self.assertIn("| quiet | 2 | 50.00% | 0 | 2 |", table)
            self.assertIn("top 1 scenarios by unanswered steps", table)

    def test_other_audit_rows_are_ignored(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", [
                {"scenario": "a", "action": "controlled_start", "category": 0},
                {"scenario": "a", "action": "press", "category": 4},
                row("a", "press", "idle"),
            ])
            _, text = self.run_report(d, "--json")
            self.assertEqual(json.loads(text)["total"]["idle"], 1)
            self.assertEqual(sum(json.loads(text)["total"].values()), 1)

    def test_top_lists_the_worst_scenarios_first_and_stops_at_the_count(self):
        rows = [row("few", "press", "quiet")] + [row("many", "press", "quiet")] * 3 + [row("mid", "press", "quiet")] * 2
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", rows)
            _, text = self.run_report(d, "--top", "2")
            section = text.split("top 2 scenarios by quiet steps")[1].split("top ")[0]
            self.assertLess(section.index("many"), section.index("mid"))
            self.assertNotIn("few", section)

    def test_no_rows_is_an_error_and_an_unknown_exit_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, "1.jsonl", [{"scenario": "a", "action": "press", "category": 4}])
            code, _ = self.run_report(d)
            self.assertEqual(code, 1)
            write(d, "2.jsonl", [row("a", "press", "sideways")])
            with self.assertRaises(SystemExit):
                self.run_report(d)


if __name__ == "__main__":
    unittest.main()
