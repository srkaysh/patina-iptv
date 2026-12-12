#!/usr/bin/env python3
"""Synthetic contract and unit tests for the weekly CI stability reporter."""
import copy
from datetime import datetime, timezone
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

SPEC = importlib.util.spec_from_file_location("stability_report", Path(__file__).with_name("stability-report.py"))
reporter = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(reporter)
ROOT = Path(__file__).resolve().parents[2]


def make_summary_zip(summary, filename="patina-failure-summary.json"):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(filename, json.dumps(summary))
    return buf.getvalue()


def make_run(
    run_id,
    *,
    attempt=1,
    event="pull_request",
    head_sha="aaaa1111bbbb2222cccc3333dddd4444eeee5555",
    conclusion="success",
    status="completed",
    created_at="2026-12-01T12:00:00Z",
    updated_at=None,
    path=reporter.WORKFLOW,
):
    return {
        "id": run_id,
        "run_attempt": attempt,
        "event": event,
        "head_sha": head_sha,
        "head_branch": "master" if event in ("push", "schedule") else "feat/synthetic",
        "conclusion": conclusion,
        "status": status,
        "created_at": created_at,
        "updated_at": updated_at or created_at,
        "path": path,
        "html_url": f"https://github.com/example/synthetic/actions/runs/{run_id}",
    }


def make_job(
    job_id,
    name,
    conclusion="success",
    *,
    steps=None,
    labels=None,
    check_run_id=None,
    completed_at=None,
):
    job = {
        "id": job_id,
        "name": name,
        "conclusion": conclusion,
        "steps": [] if steps is None else steps,
        "labels": [] if labels is None else labels,
        "html_url": f"https://github.com/example/synthetic/actions/runs/1/job/{job_id}",
    }
    if completed_at is not None:
        job["completed_at"] = completed_at
    if check_run_id is not None:
        job["check_run_url"] = f"https://api.github.com/repos/example/synthetic/check-runs/{check_run_id}"
    return job


class MockGitHubAPI:
    def __init__(self):
        self.runs = []
        self.attempts = {}       # (run_id, attempt) -> run dict
        self.jobs = {}           # (run_id, attempt) -> list[job]
        self.annotations = {}    # check_id -> list[annotation]
        self.artifacts = {}      # run_id -> list[artifact metadata]
        self.artifact_zips = {}  # artifact_id -> bytes
        self.comments = []
        self.calls = []

    def __call__(self, path, method="GET", data=None, paginate=False, binary=False, repository=reporter.REPOSITORY):
        self.calls.append((path, method, copy.deepcopy(data), paginate, binary, repository))
        if path.startswith("actions/workflows/validation.yml/runs?"):
            return [{"workflow_runs": copy.deepcopy(self.runs)}]
        if path.endswith("/jobs?per_page=100"):
            parts = path.split("/")
            run_id, attempt = int(parts[2]), int(parts[4])
            return [{"jobs": copy.deepcopy(self.jobs.get((run_id, attempt), []))}]
        if "/attempts/" in path and method == "GET":
            parts = path.split("/")
            run_id, attempt = int(parts[2]), int(parts[4])
            if (run_id, attempt) not in self.attempts:
                raise subprocess.CalledProcessError(1, "synthetic attempt 404")
            return copy.deepcopy(self.attempts[(run_id, attempt)])
        if path.startswith("check-runs/") and "/annotations" in path:
            check_id = int(path.split("/")[1])
            return [copy.deepcopy(self.annotations.get(check_id, []))]
        if path.endswith("/artifacts?per_page=100"):
            run_id = int(path.split("/")[2])
            return [{"artifacts": copy.deepcopy(self.artifacts.get(run_id, []))}]
        if path.startswith("actions/artifacts/") and path.endswith("/zip"):
            artifact_id = int(path.split("/")[2])
            if artifact_id not in self.artifact_zips:
                raise subprocess.CalledProcessError(1, "synthetic 404")
            return self.artifact_zips[artifact_id]
        if path.startswith("issues/") and path.endswith("/comments") and method == "POST":
            self.comments.append((path, copy.deepcopy(data)))
            return {"id": len(self.comments)}
        raise AssertionError(f"unexpected synthetic API path: {method} {path}")


class UnitTests(unittest.TestCase):
    def test_expected_summary_artifact_mapping_covers_all_ws2a_lanes(self):
        cases = {
            ("host / host-tests (ubuntu-24.04, core)", 1): "failure-summary-ubuntu-24.04-core-1",
            ("host / host-tests (ubuntu-24.04, app)", 2): "failure-summary-ubuntu-24.04-app-2",
            ("host / host-tests (macos-15)", 1): "failure-summary-macos-15-1",
            ("host / host-tests (macos-15, core)", 3): "failure-summary-macos-15-core-3",
            ("host / host-tests (macos-15, app)", 1): "failure-summary-macos-15-app-1",
            ("windows / windows", 2): "failure-summary-windows-2",
            ("windows / windows (core)", 1): "failure-summary-windows-core-1",
            ("windows / windows (app)", 2): "failure-summary-windows-app-2",
            ("packages / desktop-packages (macos, macos-15)", 1): "failure-summary-macos-package-1",
            ("smoke / android-smoke (tablet)", 1): None,
            ("coverage / coverage", 1): None,
            ("helpers", 1): None,
        }
        for (job_name, attempt), expected in cases.items():
            with self.subTest(job_name=job_name, attempt=attempt):
                self.assertEqual(reporter.expected_summary_artifact(job_name, attempt), expected)

    def test_parse_failure_summary_zip_validates_schema_and_corrupt_inputs(self):
        valid = {
            "schema_version": 1,
            "status": "failed",
            "step": "app-scenarios",
            "exit_code": 101,
            "failures": [{"test": "synthetic_suite::flaky_case", "panic": "timed out"}],
        }
        self.assertEqual(reporter.parse_failure_summary_zip(make_summary_zip(valid)), valid)
        self.assertIsNone(reporter.parse_failure_summary_zip(b"not-a-zip"))
        self.assertIsNone(reporter.parse_failure_summary_zip(make_summary_zip({"schema_version": 2})))
        self.assertIsNone(reporter.parse_failure_summary_zip(make_summary_zip(valid, filename="other.json")))

    def test_collect_report_exclusions_multi_attempt_artifacts_and_headline_metric(self):
        client = MockGitHubAPI()
        since = datetime(2026, 11, 25, 0, 0, tzinfo=timezone.utc)
        until = datetime(2026, 12, 2, 0, 0, tzinfo=timezone.utc)

        sha_flake = "1111111111111111111111111111111111111111"
        sha_real = "2222222222222222222222222222222222222222"
        sha_macos = "3333333333333333333333333333333333333333"
        sha_ok = "4444444444444444444444444444444444444444"
        sha_draft = "5555555555555555555555555555555555555555"
        sha_cancel = "6666666666666666666666666666666666666666"

        # Run 101: PR re-run — attempt 1 failed Windows test (artifact present), attempt 2 passed.
        client.runs.append(make_run(101, attempt=2, event="pull_request", head_sha=sha_flake,
                                    conclusion="success", created_at="2026-11-28T10:00:00Z"))
        client.attempts[(101, 1)] = make_run(101, attempt=1, event="pull_request", head_sha=sha_flake,
                                             conclusion="failure", created_at="2026-11-28T10:00:00Z")
        client.jobs[(101, 1)] = [
            make_job(1001, "windows / windows", "failure", labels=["windows-2025"],
                     steps=[{"name": "Build and check", "conclusion": "failure"}]),
            make_job(1002, "validation", "failure",
                     steps=[{"name": "Require every selected lane to pass", "conclusion": "failure"}]),
        ]
        client.artifacts[101] = [{"id": 5001, "name": "failure-summary-windows-1", "expired": False}]
        client.artifact_zips[5001] = make_summary_zip({
            "schema_version": 1,
            "status": "failed",
            "step": "app-scenarios",
            "exit_code": 101,
            "failures": [{"test": "synthetic_suite::race_case", "panic": "assertion failed: left != right"}],
        })

        # Run 102: Draft-only gate failure (all primary jobs succeeded) -> excluded.
        client.runs.append(make_run(102, attempt=1, event="pull_request", head_sha=sha_draft,
                                    conclusion="failure", created_at="2026-11-28T12:00:00Z"))
        client.jobs[(102, 1)] = [
            make_job(1010, "host / host-tests (ubuntu-24.04, core)", "success", labels=["ubuntu-24.04"]),
            make_job(1011, "validation", "failure",
                     steps=[{"name": "Require every selected lane to pass", "conclusion": "failure"}]),
            make_job(1012, "test (ubuntu-24.04)", "failure",
                     steps=[{"name": 'Run test "$RESULT" = success', "conclusion": "failure"}]),
        ]

        # Run 103: Superseded cancellation -> excluded.
        client.runs.append(make_run(103, attempt=1, event="pull_request", head_sha=sha_cancel,
                                    conclusion="cancelled", created_at="2026-11-28T13:00:00Z"))

        # Run 104: Master push failed due to unacquired macOS runner; Run 105 on same commit later passed.
        client.runs.append(make_run(104, attempt=1, event="push", head_sha=sha_macos,
                                    conclusion="failure", created_at="2026-11-29T08:00:00Z"))
        client.jobs[(104, 1)] = [
            make_job(1020, "host / host-tests (macos-15)", "cancelled", steps=[],
                     labels=["macos-15"], check_run_id=9001),
            make_job(1021, "validation", "failure",
                     steps=[{"name": "Require every selected lane to pass", "conclusion": "failure"}]),
        ]
        client.annotations[9001] = [{"annotation_level": "failure", "message": reporter.RUNNER_UNAVAILABLE}]
        client.runs.append(make_run(105, attempt=1, event="schedule", head_sha=sha_macos,
                                    conclusion="success", created_at="2026-11-29T10:00:00Z"))

        # Run 106: Ready PR failed source-scanning test (unrecovered, never passed).
        client.runs.append(make_run(106, attempt=1, event="pull_request", head_sha=sha_real,
                                    conclusion="failure", created_at="2026-11-30T09:00:00Z"))
        client.jobs[(106, 1)] = [
            make_job(1030, "host / host-tests (ubuntu-24.04, core)", "failure", labels=["ubuntu-24.04"],
                     steps=[{"name": "Run checks", "conclusion": "failure"}]),
            make_job(1031, "validation", "failure",
                     steps=[{"name": "Require every selected lane to pass", "conclusion": "failure"}]),
        ]
        client.artifacts[106] = [{"id": 5002, "name": "failure-summary-ubuntu-24.04-core-1", "expired": False}]
        client.artifact_zips[5002] = make_summary_zip({
            "schema_version": 1,
            "status": "failed",
            "step": "workspace-tests",
            "exit_code": 101,
            "failures": [{"test": "architecture::portable_crates_stay_pure", "panic": "unexpected dependency"}],
        })

        # Run 107: Clean passing ready PR run.
        client.runs.append(make_run(107, attempt=1, event="pull_request", head_sha=sha_ok,
                                    conclusion="success", created_at="2026-12-01T09:00:00Z"))

        # Run 108: Outside window -> ignored.
        client.runs.append(make_run(108, attempt=1, event="pull_request", head_sha=sha_ok,
                                    conclusion="failure", created_at="2026-11-20T09:00:00Z"))

        report = reporter.collect_report(since, until, client=client, repository="example/synthetic")
        counts = report["counts"]

        self.assertEqual(counts["total_completed_runs"], 7)
        self.assertEqual(counts["excluded_draft_gates"], 1)
        self.assertEqual(counts["excluded_superseded_cancellations"], 1)
        # Eligible: 101, 104, 105, 106, 107 (5 runs)
        self.assertEqual(counts["eligible_ready_pr_or_master_runs"], 5)
        # Confirmed test/setup flake on attempt 1: only run 101 (1/5 = 20.0%)
        self.assertEqual(counts["first_attempt_confirmed_flake_runs"], 1)
        self.assertEqual(counts["first_attempt_confirmed_flake_rate_pct"], 20.0)
        # Including confirmed runner acquisition loss: runs 101 and 104 (2/5 = 40.0%)
        self.assertEqual(counts["first_attempt_confirmed_flake_or_runner_runs"], 2)
        self.assertEqual(counts["first_attempt_confirmed_flake_or_runner_rate_pct"], 40.0)
        self.assertEqual(counts["unacquired_macos_lanes"], 1)
        self.assertEqual(counts["confirmed_flaky_lanes"], 1)
        self.assertEqual(counts["unrecovered_lanes"], 1)

        lanes = {lane["run_id"]: lane for lane in report["failed_lanes"]}
        self.assertEqual(set(lanes), {101, 104, 106})

        self.assertEqual(lanes[101]["cause"], "test_failure")
        self.assertEqual(lanes[101]["first_failure"], "synthetic_suite::race_case")
        self.assertEqual(lanes[101]["platform"], "windows")
        self.assertEqual(lanes[101]["source"], "artifact")
        self.assertTrue(lanes[101]["commit_later_passed"])
        self.assertEqual(lanes[101]["outcome"], "confirmed flake")

        self.assertEqual(lanes[104]["cause"], "unacquired_macos_runner")
        self.assertEqual(lanes[104]["platform"], "macos")
        self.assertEqual(lanes[104]["source"], "annotation")
        self.assertTrue(lanes[104]["commit_later_passed"])
        self.assertEqual(lanes[104]["outcome"], "confirmed flake")

        self.assertEqual(lanes[106]["cause"], "source_lint_test")
        self.assertEqual(lanes[106]["platform"], "linux")
        self.assertFalse(lanes[106]["commit_later_passed"])
        self.assertEqual(lanes[106]["outcome"], "unrecovered")

        markdown = reporter.render_markdown(report)
        self.assertIn(reporter.MARKER, markdown)
        self.assertIn("20.0%", markdown)
        self.assertIn("docs/plans/2026-12-01-ci-stability.md", markdown)
        self.assertIn("52** unwanted failed lane jobs", markdown)
        self.assertIn("synthetic_suite::race_case", markdown)
        self.assertIn("Unacquired macOS runner", markdown)
        self.assertIn("confirmed flake", markdown)
        self.assertIn("unrecovered", markdown)

    def test_fallback_when_artifact_missing_or_expired_and_non_runner_cancel_ignored(self):
        client = MockGitHubAPI()
        since = datetime(2026, 11, 25, 0, 0, tzinfo=timezone.utc)
        until = datetime(2026, 12, 2, 0, 0, tzinfo=timezone.utc)

        sha = "7777777777777777777777777777777777777777"
        client.runs.append(make_run(201, attempt=1, event="pull_request", head_sha=sha,
                                    conclusion="failure", created_at="2026-12-01T01:00:00Z"))
        client.jobs[(201, 1)] = [
            make_job(2001, "windows / windows", "failure", labels=["windows-2025"],
                     steps=[{"name": "Fetch mpv runtime", "conclusion": "failure"}]),
            make_job(2002, "smoke / android-smoke (tablet)", "failure", labels=["ubuntu-24.04"],
                     steps=[{"name": "Run emulator smoke", "conclusion": "failure"}]),
            # Cancelled sibling without RUNNER_UNAVAILABLE annotation must be ignored.
            make_job(2003, "host / host-tests (macos-15)", "cancelled", steps=[],
                     labels=["macos-15"], check_run_id=9002),
            make_job(2004, "validation", "failure",
                     steps=[{"name": "Require every selected lane to pass", "conclusion": "failure"}]),
        ]
        client.artifacts[201] = [{"id": 5099, "name": "failure-summary-windows-1", "expired": True}]
        client.annotations[9002] = []

        report = reporter.collect_report(since, until, client=client, repository="example/synthetic")
        by_job = {lane["job_name"]: lane for lane in report["failed_lanes"]}
        self.assertEqual(set(by_job), {"windows / windows", "smoke / android-smoke (tablet)"})
        self.assertEqual(by_job["windows / windows"]["cause"], "setup_or_network")
        self.assertEqual(by_job["windows / windows"]["first_failure"], "Fetch mpv runtime")
        self.assertEqual(by_job["windows / windows"]["source"], "job_step")
        self.assertEqual(by_job["smoke / android-smoke (tablet)"]["cause"], "android_smoke")
        self.assertEqual(by_job["smoke / android-smoke (tablet)"]["platform"], "android")

    def test_new_gate_needs_an_explicit_draft_marker(self):
        gate = {"name": "Require every selected lane to pass", "conclusion": "failure"}
        for result in ("skipped", "success"):
            marker = {"name": "Record draft-only deferral", "conclusion": result}
            job = make_job(1, "validation", "failure", steps=[gate, marker])
            self.assertEqual(reporter.draft_gate_failure(job), result == "success")

    def test_opt_in_timing_counts_assigned_work_once_and_keeps_gate_setup_failures(self):
        client = MockGitHubAPI()
        client.runs = [make_run(1), make_run(2, conclusion="cancelled"), make_run(3, conclusion="failure"),
                       make_run(4), make_run(5, attempt=2)]
        job = dict(make_job(1, "host / host-tests (macos-15)"), runner_id=10,
                   created_at="2026-12-01T12:00:00Z", started_at="2026-12-01T12:01:00Z",
                   completed_at="2026-12-01T12:07:00Z")
        client.jobs[1, 1] = [job, dict(job, id=10, name="test (macos-15)", labels=["ubuntu-24.04"])]
        client.jobs[2, 1] = [
            dict(job, id=2, started_at="2026-12-01T12:04:00Z", conclusion="cancelled"),
            dict(job, id=3), dict(job, id=4, runner_id=None), dict(job, id=5, started_at=None),
            dict(job, id=6, started_at="2026-12-01T12:08:00Z"),
            dict(job, id=8, name="windows", created_at="2026-12-01T12:02:00Z"),
            dict(job, id=9, name="windows", created_at=None),
        ]
        client.jobs[3, 1] = [make_job(7, "validation", "failure",
                                      steps=[{"name": "Checkout", "conclusion": "failure"}])]
        client.jobs[5, 2] = [job]
        window = (datetime(2026, 12, 1, tzinfo=timezone.utc), datetime(2026, 12, 2, tzinfo=timezone.utc))
        default = reporter.collect_report(*window, client=client)
        self.assertNotIn("runner_timing", default)
        self.assertEqual(default["counts"]["excluded_draft_gates"], 0)
        self.assertEqual([lane["first_failure"] for lane in default["failed_lanes"]], ["Checkout"])
        self.assertIn("setup_or_network", default["by_cause"])
        self.assertEqual(sum("/jobs?" in call[0] for call in client.calls), 1)
        client.calls.clear()
        report = reporter.collect_report(*window, client=client, runner_timing=True)
        self.assertEqual(sum("/jobs?" in call[0] for call in client.calls), 4)
        self.assertEqual(report["counts"], default["counts"])
        self.assertEqual(report["runner_timing"]["runs_without_jobs"], 1)
        self.assertEqual(report["runner_timing"]["platforms"]["linux"]["wait_samples"], 1)
        self.assertEqual(report["runner_timing"]["platforms"]["macos"], {
            "wait_samples": 3, "wait_p50_minutes": 1, "wait_p90_minutes": 4, "cancelled_run_minutes": 9,
        })
        self.assertIn("| macos | 3 | 1.0 | 4.0 | 9.0 |", reporter.render_markdown(report))
        self.assertIn("| windows | 0 | — | — | 12.0 |", reporter.render_markdown(report))

    def test_cli_dry_run_is_read_only_and_post_comments_on_issue_496(self):
        client = MockGitHubAPI()
        fixed_now = datetime(2026, 12, 2, 7, 15, tzinfo=timezone.utc)
        client.runs.append(make_run(301, attempt=1, event="push",
                                    conclusion="success", created_at="2026-12-01T12:00:00Z"))

        with tempfile.TemporaryDirectory() as tmp:
            json_out = Path(tmp) / "report.json"
            md_out = Path(tmp) / "report.md"
            summary_out = Path(tmp) / "step-summary.md"

            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary_out)}), patch("sys.stdout", io.StringIO()):
                rc = reporter.main(
                    ["--days", "7", "--post", "--dry-run", "--json", str(json_out), "--markdown", str(md_out)],
                    client=client,
                    now=fixed_now,
                )
            self.assertEqual(rc, 0)
            self.assertEqual(client.comments, [])
            self.assertTrue(json_out.is_file())
            self.assertTrue(md_out.is_file())
            self.assertIn(reporter.MARKER, summary_out.read_text(encoding="utf-8"))
            self.assertEqual(json.loads(json_out.read_text(encoding="utf-8"))["schema_version"], 1)

            with patch.dict(os.environ, {}, clear=False), patch("sys.stdout", io.StringIO()):
                os.environ.pop("GITHUB_STEP_SUMMARY", None)
                rc = reporter.main(["--days", "7", "--post", "--issue", "496"], client=client, now=fixed_now)
            self.assertEqual(rc, 0)
            self.assertEqual(len(client.comments), 1)
            self.assertEqual(client.comments[0][0], "issues/496/comments")
            self.assertIn(reporter.MARKER, client.comments[0][1]["body"])

    def test_markdown_escapes_pipes_and_backticks_in_untrusted_names(self):
        report = {
            "schema_version": 1,
            "repository": "example/synthetic",
            "window": {"since": "2026-11-25T00:00:00Z", "until": "2026-12-02T00:00:00Z"},
            "counts": {
                "total_completed_runs": 1,
                "excluded_draft_gates": 0,
                "excluded_superseded_cancellations": 0,
                "eligible_ready_pr_or_master_runs": 1,
                "first_attempt_confirmed_flake_runs": 0,
                "first_attempt_confirmed_flake_rate_pct": 0.0,
                "first_attempt_confirmed_flake_or_runner_runs": 0,
                "first_attempt_confirmed_flake_or_runner_rate_pct": 0.0,
                "first_attempt_unacquired_macos_runs": 0,
                "total_failed_lanes": 1,
                "confirmed_flaky_lanes": 0,
                "unacquired_macos_lanes": 0,
                "unrecovered_lanes": 1,
            },
            "baseline": reporter.BASELINE,
            "by_cause": {"test_failure": {"total": 1, "confirmed_flake": 0, "unrecovered": 1}},
            "by_platform": {"linux": {"total": 1, "confirmed_flake": 0, "unrecovered": 1}},
            "top_recurring": [{"cause": "test_failure", "first_failure": "mod::a|b`c", "count": 1}],
            "failed_lanes": [{
                "run_id": 401,
                "attempt": 1,
                "event": "pull_request",
                "head_sha": "abcdef0123456789",
                "created_at": "2026-12-01T00:00:00Z",
                "run_url": "https://github.com/example/synthetic/actions/runs/401",
                "job_id": 1,
                "job_name": "host / host-tests (ubuntu-24.04, app)",
                "job_url": "https://github.com/example/synthetic/actions/runs/401/job/1",
                "platform": "linux",
                "cause": "test_failure",
                "first_failure": "mod::a|b`c",
                "detail": "mod::a|b`c",
                "source": "artifact",
                "commit_later_passed": False,
                "outcome": "unrecovered",
            }],
        }
        md = reporter.render_markdown(report)
        self.assertIn("`mod::a\\|b'c`", md)

    def test_wasm_lint_steps_classify_as_lint_and_wasm_tests_as_test(self):
        for step in ("app-wasm", "runtime-wasm", "web-adapters-wasm", "tizen-nsh-wasm"):
            cause, target, _ = reporter.classify_from_summary({"schema_version": 1, "step": step, "failures": []})
            self.assertEqual((cause, target), ("lint_or_compile", step))
        cause, target, _ = reporter.classify_from_summary({"schema_version": 1, "step": "wasm-tests", "failures": []})
        self.assertEqual((cause, target), ("test_failure", "wasm-tests"))

    def test_truncation_missing_attempt1_and_overlapping_completion_times(self):
        client = MockGitHubAPI()
        since = datetime(2026, 11, 25, 0, 0, tzinfo=timezone.utc)
        until = datetime(2026, 12, 2, 0, 0, tzinfo=timezone.utc)
        sha_overlap = "8888888888888888888888888888888888888888"

        # Oldest run dropped by max_runs=3
        client.runs.append(make_run(500, created_at="2026-11-26T00:00:00Z"))
        # Run 501 created at 10:00, fails at 12:00.
        client.runs.append(make_run(501, event="pull_request", head_sha=sha_overlap, conclusion="failure",
                                    created_at="2026-12-01T10:00:00Z", updated_at="2026-12-01T12:00:00Z"))
        client.jobs[(501, 1)] = [
            make_job(5011, "windows / windows", "failure", labels=["windows-2025"],
                     steps=[{"name": "Run checks", "conclusion": "failure"}],
                     completed_at="2026-12-01T12:00:00Z"),
        ]
        # Run 502 created at 11:00, passes at 11:30 (BEFORE 501 failed -> must NOT count as recovery).
        client.runs.append(make_run(502, event="push", head_sha=sha_overlap, conclusion="success",
                                    created_at="2026-12-01T11:00:00Z", updated_at="2026-12-01T11:30:00Z"))
        # Run 503 has attempt 2 passing, but attempt 1 metadata is unavailable -> incomplete run, not eligible.
        client.runs.append(make_run(503, attempt=2, event="pull_request", conclusion="success",
                                    created_at="2026-12-01T13:00:00Z", updated_at="2026-12-01T13:10:00Z"))

        report = reporter.collect_report(since, until, client=client, repository="example/synthetic", max_runs=3)
        counts = report["counts"]
        self.assertEqual(counts["matching_completed_runs"], 4)
        self.assertEqual(counts["total_completed_runs"], 3)
        self.assertEqual(counts["truncated_runs"], 1)
        self.assertEqual(counts["incomplete_runs"], 1)
        # Only runs 501 and 502 are eligible (500 truncated, 503 missing attempt 1).
        self.assertEqual(counts["eligible_ready_pr_or_master_runs"], 2)
        self.assertEqual(len(report["failed_lanes"]), 1)
        self.assertFalse(report["failed_lanes"][0]["commit_later_passed"])
        self.assertEqual(report["failed_lanes"][0]["outcome"], "unrecovered")

        md = reporter.render_markdown(report)
        self.assertIn("truncated to newest **3** of **4** matching runs", md)
        self.assertIn("**1** run(s) omitted from first-attempt metrics", md)

    def test_workflow_permissions_schedule_and_safety_contract(self):
        workflow = (ROOT / ".github/workflows/stability-report.yml").read_text(encoding="utf-8")
        self.assertIn("schedule:\n    - cron:", workflow)
        self.assertIn("workflow_dispatch:", workflow)
        self.assertIn("dry_run:", workflow)
        self.assertIn("default: true", workflow)
        self.assertIn("permissions: {}", workflow)
        self.assertIn("group: weekly-stability-report\n  cancel-in-progress: false", workflow)
        self.assertIn("ref: master", workflow)
        self.assertNotIn("actions/download-artifact", workflow)
        self.assertNotIn("actions: write", workflow)
        for perm in ("contents: read", "actions: read", "checks: read", "issues: write"):
            self.assertIn(perm, workflow)
        self.assertIn("python3 tools/ci/stability-report.py", workflow)
        self.assertNotIn("nightly-alert.py", workflow)


if __name__ == "__main__":
    unittest.main()
