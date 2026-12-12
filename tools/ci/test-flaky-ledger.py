#!/usr/bin/env python3
"""Tests for tools/ci/flaky-ledger.py with a fake GitHub API (no network)."""
from datetime import datetime, timezone
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("ledger", Path(__file__).with_name("flaky-ledger.py"))
ledger = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ledger)

NOW = datetime(2026, 12, 11, 12, 0, tzinfo=timezone.utc)
PR_SHA = "b" * 40

APP_LOG = """﻿2026-12-11T02:00:00.0000000Z running 3 tests
2026-12-11T02:00:01.0000000Z \x1b[31mthread 'guide_nav::pans' (101) panicked at crates/iptv-app/tests/app/guide_nav.rs:120:5:\x1b[0m
2026-12-11T02:00:01.0000000Z wheel moved toward later listings never happened
2026-12-11T02:00:03.0000000Z thread '<unnamed>' (7) panicked at crates\\iptv-net\\src\\mock.rs:40:9:
2026-12-11T02:00:03.0000000Z request ended before complete headers (see #496, @someone)
2026-12-11T02:00:03.0000000Z thread 'iptv-net' (8) panicked at crates/iptv-runtime/src/native/execution.rs:10:9:
2026-12-11T02:00:03.0000000Z worker stopped
2026-12-11T02:00:04.0000000Z test guide_nav::pans ... FAILED
2026-12-11T02:00:04.0000000Z
2026-12-11T02:00:04.0000000Z failures:
2026-12-11T02:00:04.0000000Z
2026-12-11T02:00:04.0000000Z ---- guide_nav::pans stdout ----
2026-12-11T02:00:04.0000000Z thread 'guide_nav::pans' (99) panicked at crates/iptv-app/tests/app/isolated.rs:206:5:
2026-12-11T02:00:04.0000000Z guide_nav::pans failed in its own process
2026-12-11T02:00:04.0000000Z
2026-12-11T02:00:04.0000000Z failures:
2026-12-11T02:00:04.0000000Z     guide_nav::pans
2026-12-11T02:00:04.0000000Z     guide_nav::only_listed
2026-12-11T02:00:04.0000000Z
2026-12-11T02:00:05.0000000Z ##[error]Process completed with exit code 101.
"""
SOAK_LOG = """thread 'live::soak_tests::seeded_soak_fresh_random_seed' (3) panicked at crates/iptv-net/src/live/soak_tests.rs:1107:17:
error: test failed, to rerun pass `-p iptv-net --lib`
Invariant 2 failed: seed=0xc1b468ddf91ed789 lag=6.2s > bound=6s
"""
FLOOR_LOG = """Coverage floor check failed for:
  iptv-app: 89.91% < floor 90.0%
##[error]Process completed with exit code 1.
"""
DMG_LOG = """Checking the DMG
dist/Patina.dmg stayed locked exclusively for 60s; open by:
diskimage 45821 runner 6u REG dist/Patina.dmg
##[error]Process completed with exit code 1.
Post job cleanup.
"""
APT_LOG = """##[warning]apt fetch failed or timed out; trying the configured Ubuntu mirror
##[error]apt downloads failed after mirror retry (100)
##[error]Process completed with exit code 1.
"""
HANG_LOG = "running 40 tests\n##[error]The operation was canceled.\n"


def run(identifier=501, attempt=1, **overrides):
    return {"id": identifier, "run_attempt": attempt, "event": "push", "head_branch": "master",
            "status": "completed", "conclusion": "failure", "created_at": f"2026-12-11T0{identifier % 10}:00:00Z",
            "head_sha": f"{identifier:040d}", "path": ".github/workflows/validation.yml@refs/heads/master",
            "head_repository": {"full_name": ledger.REPOSITORY}} | overrides


def job(identifier, name, conclusion="failure", step="Validate the host tier"):
    return {"id": identifier, "name": name, "conclusion": conclusion,
            "check_run_url": f"https://api.github.com/repos/x/check-runs/{identifier}",
            "steps": [{"name": "Set up job", "conclusion": "success"}, {"name": step, "conclusion": conclusion}]}


def pr_run(identifier, created, event="pull_request", number=42, status="completed"):
    return {"id": identifier, "run_attempt": 1, "status": status, "event": event, "created_at": created,
            "pull_requests": [{"number": number}], "head_branch": f"feature-{number}",
            "head_repository": {"full_name": ledger.REPOSITORY}}


class FakeGitHub:
    """Validation attempts by (run id, attempt); PR runs and their jobs; one ledger issue."""

    def __init__(self, attempts, jobs, pr_runs=(), pr_jobs=None, issues=(), pulls=None, annotations=None,
                 listed=None, fail_comment=False):
        self.attempts, self.jobs = attempts, jobs
        self.pr_runs, self.pr_jobs = list(pr_runs), pr_jobs or {}
        self.issues, self.annotations = list(issues), annotations or {}
        self.listed = listed if listed is not None else {key[0]: attempt for key, attempt in attempts.items()}
        self.pulls = pulls
        self.fail_comment = fail_comment
        self.writes, self.posted = [], []

    def __call__(self, path, method="GET", data=None, paginate=False):
        if method != "GET":
            self.writes.append((method, path, data))
            if path == "issues":
                self.issues.append({"number": 7, "body": data["body"]})
                return {"number": 7}
            if path.endswith("/comments"):
                if self.fail_comment:
                    raise subprocess.CalledProcessError(1, "gh")
                self.posted.append(data["body"])
                return {}
            self.issues[0]["body"] = data["body"]
            return {}
        if path in getattr(self, "broken", ()):
            raise subprocess.CalledProcessError(1, "gh")
        if path.startswith("actions/workflows/validation.yml/runs?event="):
            kind = path.split("event=")[1].split("&")[0]
            return {"workflow_runs": [item for item in self.listed.values() if item["event"] == kind]}
        if path.startswith("actions/runs/") and "/attempts/" in path and path.count("/") == 4:
            _, _, run_id, _, number = path.split("/")
            return self.attempts[(int(run_id), int(number))]
        if path.startswith("actions/runs/") and path.endswith("/jobs?per_page=100"):
            _, _, run_id, _, number, _ = path.split("/")
            if (int(run_id), int(number)) in self.pr_jobs:
                return [{"jobs": self.pr_jobs[(int(run_id), int(number))]}]
            if int(run_id) in self.pr_jobs:
                return [{"jobs": self.pr_jobs[int(run_id)]}]
            return [{"jobs": self.jobs[(int(run_id), int(number))]}]
        if path.startswith("issues?state=all"):
            return [list(self.issues)]
        if path.startswith("issues/7/comments?since="):
            return [[{"body": body, "user": {"login": "github-actions[bot]"}} for body in self.posted]
                    + [{"body": text, "user": {"login": "someone"}} for text in getattr(self, "quoted", [])]]
        if path.startswith("commits/") and path.endswith("/pulls"):
            if self.pulls is not None:
                return self.pulls
            return [{"number": 42, "merged_at": "2026-12-11T01:00:00Z", "base": {"ref": "master"},
                     "head": {"sha": PR_SHA, "ref": "feature-42", "repo": {"full_name": ledger.REPOSITORY}}}]
        if path.startswith(f"actions/workflows/validation.yml/runs?head_sha={PR_SHA}"):
            return {"workflow_runs": self.pr_runs}
        if path.startswith("check-runs/"):
            return [self.annotations.get(int(path.split("/")[1]), [])]
        raise AssertionError(f"unexpected call {method} {path}")


LOGS = {1: APP_LOG, 2: SOAK_LOG, 3: FLOOR_LOG, 4: DMG_LOG, 5: APT_LOG, 6: HANG_LOG}


class LedgerTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.event_path = Path(directory.name) / "event.json"
        self.event(run())
        self.environment = {"GITHUB_REPOSITORY": ledger.REPOSITORY, "GITHUB_REF": "refs/heads/master",
                            "GITHUB_EVENT_NAME": "workflow_run", "GITHUB_EVENT_PATH": str(self.event_path)}

    def event(self, payload):
        self.event_path.write_text(json.dumps({"workflow_run": payload}))

    def record(self, client, now=NOW, logs=LOGS):
        return ledger.record(client, self.environment, read_log=lambda job_id: logs.get(job_id, ""), now=now)

    def one(self, jobs, **options):
        return FakeGitHub({(501, 1): run()}, {(501, 1): jobs}, **options)

    def test_names_tests_threads_seeds_and_floors_and_compares_with_the_pull_request(self):
        client = self.one([job(1, "host / host-tests (ubuntu-24.04, app)"), job(2, "coverage / coverage"),
                           job(3, "coverage / coverage"), job(9, "validation", step="Require every selected lane"),
                           job(10, "windows / windows", "success")],
                          pr_runs=[pr_run(900, "2026-12-11T00:30:00Z")],
                          pr_jobs={900: [job(11, "host / host-tests (ubuntu-24.04)", "success")]})
        entries = self.record(client)
        found = {entry["name"]: entry for entry in entries}
        self.assertEqual(set(found), {
            "guide_nav::pans", "guide_nav::only_listed", "<unnamed> at crates/iptv-net/src/mock.rs:40:9",
            "iptv-net at crates/iptv-runtime/src/native/execution.rs:10:9",
            "live::soak_tests::seeded_soak_fresh_random_seed", "coverage floor: iptv-app"})
        pans = found["guide_nav::pans"]
        self.assertEqual((pans["detail"], pans["on_pr"], pans["pr"]),
                         ("wheel moved toward later listings never happened", "passed", 42))
        soak = found["live::soak_tests::seeded_soak_fresh_random_seed"]
        self.assertEqual((soak["seed"], soak["on_pr"]), ("0xc1b468ddf91ed789", "not run"))
        self.assertEqual(found["coverage floor: iptv-app"]["detail"], "iptv-app: 89.91% < floor 90.0%")
        self.assertNotIn("validation", {entry["job"] for entry in entries})

        [comment] = client.posted
        self.assertTrue(comment.startswith(ledger.RUN_MARKER.format("501:1")))
        self.assertIn("`guide_nav::pans` in [host / host-tests (ubuntu-24.04, app)]", comment)
        self.assertIn("**passed** on #42", comment)
        self.assertIn("seed `0xc1b468ddf91ed789`", comment)
        self.assertIn(": `request ended before complete headers (see #496, @someone)`", comment)
        body = client.issues[0]["body"]
        self.assertIn("| 1 | 1 | `guide_nav::pans` |", body)
        self.assertNotIn('"detail"', ledger.STATE.search(body)[1])
        self.assertEqual(ledger.read_state(client.issues[0])["runs"], ["501:1"])

    def test_steps_report_their_last_output_and_hangs_are_timeouts(self):
        client = self.one([job(4, "candidate / package (macos, macos-15)", step="Check the DMG"),
                           job(5, "candidate / package (linux, ubuntu-24.04)", step="Linux packages"),
                           job(6, "host / host-tests (macos-15, core)", "cancelled"),
                           job(12, "smoke / smoke", "cancelled")],
                          annotations={6: [{"annotation_level": "failure",
                                           "message": "The job has exceeded the maximum execution time of 1h0m0s"}]})
        found = {entry["job"]: entry for entry in self.record(client)}
        self.assertEqual(found["candidate / package (macos, macos-15)"]["detail"],
                         "dist/Patina.dmg stayed locked exclusively for 60s; open by: (exit 1)")
        self.assertEqual(found["candidate / package (linux, ubuntu-24.04)"]["detail"],
                         "apt downloads failed after mirror retry (100)")
        self.assertEqual(found["host / host-tests (macos-15, core)"]["name"],
                         "host / host-tests (macos-15, core): timed out in Validate the host tier")
        self.assertNotIn("smoke / smoke", found, "a superseded cancel is not a failure")

    def test_the_seal_is_recorded_only_when_it_failed_on_its_own(self):
        client = self.one([job(4, "seal-candidate", step="Bind the candidate"), job(9, "validation")])
        [entry] = self.record(client)
        self.assertEqual(entry["name"], "seal-candidate: failed in Bind the candidate")
        client = self.one([job(4, "seal-candidate"), job(5, "candidate / package (linux, ubuntu-24.04)")])
        self.assertEqual({entry["job"] for entry in self.record(client)}, {"candidate / package (linux, ubuntu-24.04)"})

    def test_pull_request_results_use_its_own_newest_run_and_matching_job_names(self):
        jobs = [job(1, "windows / windows")]
        runs = [pr_run(900, "2026-12-11T00:10:00Z"), pr_run(901, "2026-12-11T00:50:00Z"),
                pr_run(902, "2026-12-11T00:55:00Z", event="workflow_dispatch"),
                pr_run(903, "2026-12-11T00:56:00Z", number=77), pr_run(904, "2026-12-11T00:57:00Z", status="queued")]
        pr_jobs = {900: [job(20, "windows / windows (app)", "success")],
                   901: [job(21, "windows / windows (app)", "failure"), job(22, "windows / windows (core)", "success")],
                   902: [job(23, "windows / windows", "success")], 903: [job(24, "windows / windows", "success")]}
        [entry, *_] = self.record(self.one(jobs, pr_runs=runs, pr_jobs=pr_jobs))
        self.assertEqual(entry["on_pr"], "failed", "the newest PR run decides; manual and other PRs' runs do not")
        pr_jobs[901] = [job(21, "windows / windows (app)", "skipped")]
        [entry, *_] = self.record(self.one(jobs, pr_runs=runs, pr_jobs=pr_jobs))
        self.assertEqual(entry["on_pr"], "passed", "a skipped job falls back to the older run")
        pr_jobs = {900: [job(20, "host / host-tests (ubuntu-24.04)", "success")]}
        [entry, *_] = self.record(self.one([job(1, "host / host-tests (macos-15, core)")],
                                           pr_runs=runs[:1], pr_jobs=pr_jobs))
        self.assertEqual(entry["on_pr"], "not run", "another platform's job is not the same job")
        [entry, *_] = self.record(self.one(jobs, pr_runs=[]))
        self.assertEqual((entry["pr"], entry["on_pr"]), (42, "no run"))
        [entry, *_] = self.record(self.one(jobs, pulls=[{"number": 5, "merged_at": None, "base": {"ref": "master"},
                                                         "head": {"sha": PR_SHA}}]))
        self.assertEqual((entry["pr"], entry["on_pr"]), (None, "no pull request"))

    def test_reconciles_replaced_observers_and_earlier_attempts(self):
        attempts = {(501, 1): run(), (502, 1): run(502, conclusion="success"),
                    (503, 1): run(503), (503, 2): run(503, 2, conclusion="success"),
                    (504, 1): run(504, conclusion="cancelled"), (505, 1): run(505, status="in_progress")}
        jobs = {(501, 1): [job(2, "coverage / coverage")], (503, 1): [job(3, "coverage / coverage")],
                (504, 1): [job(12, "smoke / smoke", "cancelled")]}
        listed = {502: attempts[(502, 1)], 503: attempts[(503, 2)], 504: attempts[(504, 1)], 505: attempts[(505, 1)]}
        client = FakeGitHub(attempts, jobs, listed=listed)
        self.event(run(503, 1))
        entries = self.record(client)
        self.assertEqual(sorted(entry["run"] for entry in entries), [503])
        self.event(run(501))
        self.assertEqual([entry["run"] for entry in self.record(client)], [501])
        self.assertEqual(ledger.read_state(client.issues[0])["runs"], ["503:1", "504:1", "501:1"])
        self.assertEqual(len(client.posted), 2)
        before = list(client.writes)
        self.assertEqual(self.record(client), [])
        self.assertEqual(client.writes, before, "nothing new and an unchanged table write nothing")

    def test_a_failed_comment_is_retried_and_a_written_one_is_not_repeated(self):
        client = self.one([job(2, "coverage / coverage")], fail_comment=True)
        with self.assertRaises(RuntimeError):
            self.record(client)
        self.assertEqual(ledger.read_state(client.issues[0])["runs"], [], "an attempt without its comment is not done")
        client.fail_comment = False
        self.record(client)
        self.assertEqual(len(client.posted), 1)
        state = ledger.read_state(client.issues[0])
        state["runs"] = []
        client.issues[0]["body"] = ledger.body(state, NOW)
        self.record(client)
        self.assertEqual(len(client.posted), 1, "the marker stops a second comment after a lost journal write")

    def test_runner_loss_gate_failures_and_runs_without_failed_jobs_are_recorded(self):
        lost = [{"annotation_level": "failure",
                 "message": "The job was not acquired by Runner of type hosted even after multiple attempts"}]
        client = self.one([{"id": 6, "name": "host / host-tests (macos-15)", "conclusion": "cancelled", "steps": [],
                            "check_run_url": "https://api.github.com/repos/x/check-runs/6"},
                           job(9, "validation", step="Require every selected lane to pass")], annotations={6: lost})
        [entry] = self.record(client)
        self.assertEqual(entry["name"], "host / host-tests (macos-15): runner never started for (no failed step recorded)")
        self.assertIn("not acquired by Runner", entry["detail"])
        client = self.one([job(9, "validation", step="Check out"), job(10, "windows / windows", "success")])
        [entry] = self.record(client)
        self.assertEqual(entry["name"], "validation: failed in Check out", "a gate that failed on its own is recorded")
        client = FakeGitHub({(501, 1): run()}, {(501, 1): []})
        [entry] = self.record(client)
        self.assertEqual(entry["name"], "Validation: failed without a failed job")

    def test_one_job_keeps_at_most_twenty_entries(self):
        many = "".join(f"thread 't::{index}' (1) panicked at crates/a.rs:1:1:\nboom\n" for index in range(50))
        client = self.one([job(1, "host / host-tests (ubuntu-24.04, app)"), job(2, "coverage / coverage")])
        entries = self.record(client, logs={1: many, 2: SOAK_LOG})
        app = [entry for entry in entries if entry["job"].startswith("host")]
        self.assertEqual(len(app), ledger.PER_JOB)
        self.assertEqual(app[-1]["name"], "host / host-tests (ubuntu-24.04, app): 31 more failures")
        self.assertIn("live::soak_tests::seeded_soak_fresh_random_seed", {entry["name"] for entry in entries})

    def test_a_failing_attempt_does_not_block_later_ones(self):
        attempts = {(501, 1): run(), (502, 1): run(502)}
        client = FakeGitHub(attempts, {(501, 1): [job(1, "coverage / coverage")], (502, 1): [job(2, "coverage / coverage")]})

        def flaky(job_id):
            if job_id == 1:
                raise RuntimeError("HTTP 502")
            return SOAK_LOG
        with self.assertRaisesRegex(RuntimeError, "501:1"):
            ledger.record(client, self.environment, read_log=flaky, now=NOW)
        self.assertEqual(ledger.read_state(client.issues[0])["runs"], ["502:1"])
        self.assertEqual(len(client.posted), 1)

    def test_journal_text_cannot_close_its_comment_and_pruned_keys_do_not_double_count(self):
        log = "thread 'w --> x' (1) panicked at crates/a.rs:1:1:\nboom\n"
        client = self.one([job(1, "host / host-tests (ubuntu-24.04, app)")])
        self.record(client, logs={1: log})
        self.assertEqual(ledger.read_state(client.issues[0])["entries"][0]["name"], "w --> x at crates/a.rs:1:1")
        state = ledger.read_state(client.issues[0])
        state["runs"] = []
        client.issues[0]["body"] = ledger.body(state, NOW)
        self.record(client, logs={1: log})
        self.assertEqual(len(ledger.read_state(client.issues[0])["entries"]), 1)

    def test_only_the_bots_own_comment_counts_as_posted(self):
        client = self.one([job(2, "coverage / coverage")])
        client.quoted = [ledger.RUN_MARKER.format("501:1") + " quoted by a person"]
        self.record(client)
        self.assertEqual(len(client.posted), 1)

    def test_pull_request_reruns_timeouts_and_unlinked_runs(self):
        jobs = [job(1, "windows / windows")]
        rerun = pr_run(900, "2026-12-11T00:10:00Z") | {"run_attempt": 2}
        pr_jobs = {(900, 2): [job(31, "coverage / coverage", "success")],
                   (900, 1): [job(30, "windows / windows (app)", "success"), job(32, "coverage / coverage")]}
        [entry, *_] = self.record(self.one(jobs, pr_runs=[rerun], pr_jobs=pr_jobs))
        self.assertEqual(entry["on_pr"], "passed", "results kept from the attempt a re-run did not repeat")
        timeout = [{"annotation_level": "failure", "message": "The job has exceeded the maximum execution time"}]
        pr_jobs = {900: [job(40, "windows / windows (core)", "success"), job(41, "windows / windows (app)", "cancelled")]}
        [entry, *_] = self.record(self.one(jobs, pr_runs=[pr_run(900, "2026-12-11T00:10:00Z")], pr_jobs=pr_jobs,
                                           annotations={41: timeout}))
        self.assertEqual(entry["on_pr"], "failed", "a timed-out half of a split lane is a failure")
        merged = pr_run(900, "2026-12-11T00:10:00Z") | {"pull_requests": []}
        [entry, *_] = self.record(self.one(jobs, pr_runs=[merged], pr_jobs={900: [job(30, "windows / windows", "success")]}))
        self.assertEqual(entry["on_pr"], "passed", "a deleted branch's runs are still the PR's by branch")
        fork = merged | {"head_repository": {"full_name": "someone/fork"}}
        [entry, *_] = self.record(self.one(jobs, pr_runs=[fork], pr_jobs={900: [job(30, "windows / windows", "success")]}))
        self.assertEqual(entry["on_pr"], "no run", "another repository's run at the same commit is not the PR's")

    def test_attempts_older_than_the_window_are_not_backfilled(self):
        client = FakeGitHub({(501, 1): run(created_at="2026-10-01T00:00:00Z")}, {(501, 1): [job(2, "coverage / coverage")]})
        self.event(run(created_at="2026-10-01T00:00:00Z"))
        self.assertEqual(self.record(client), [])
        self.assertEqual(client.writes, [])

    def test_split_lanes_match_their_whole_but_not_their_siblings(self):
        self.assertTrue(ledger.same_job("windows / windows (app)", "windows / windows"))
        self.assertTrue(ledger.same_job("host / host-tests (ubuntu-24.04, app)", "host / host-tests (ubuntu-24.04)"))
        self.assertFalse(ledger.same_job("host / host-tests (ubuntu-24.04, core)", "host / host-tests (ubuntu-24.04, app)"))
        self.assertFalse(ledger.same_job("host / host-tests (macos-15)", "host / host-tests (ubuntu-24.04)"))
        pr_jobs = {900: [job(40, "host / host-tests (ubuntu-24.04, app)", "success"),
                         job(41, "host / host-tests (ubuntu-24.04, core)")]}
        [entry, *_] = self.record(self.one([job(1, "host / host-tests (ubuntu-24.04, app)")],
                                           pr_runs=[pr_run(900, "2026-12-11T00:10:00Z")], pr_jobs=pr_jobs))
        self.assertEqual(entry["on_pr"], "passed", "a failed core job says nothing about the app job")

    def test_an_unreadable_attempt_does_not_stop_the_others(self):
        attempts = {(501, 2): run(attempt=2), (502, 1): run(502)}
        client = FakeGitHub(attempts, {(501, 2): [job(1, "coverage / coverage")], (502, 1): [job(2, "coverage / coverage")]})
        client.listed = {501: run(attempt=2), 502: run(502)}
        client.broken = {"actions/runs/501/attempts/1"}
        self.event(run(502))
        with self.assertRaisesRegex(RuntimeError, "501:1"):
            self.record(client)
        self.assertEqual(sorted(ledger.read_state(client.issues[0])["runs"]), ["501:2", "502:1"])

    def test_green_runs_write_nothing_new_but_age_out_the_table(self):
        green = FakeGitHub({(501, 1): run(conclusion="success")}, {})
        self.assertEqual(self.record(green), [])
        self.assertEqual(green.writes, [])
        client = self.one([job(2, "coverage / coverage")])
        self.record(client)
        client.attempts = {(501, 1): run(conclusion="success")}
        client.listed = {501: client.attempts[(501, 1)]}
        state = ledger.read_state(client.issues[0])
        state["runs"] = []
        client.issues[0]["body"] = ledger.body(state, NOW)
        self.record(client, now=datetime(2027, 1, 20, tzinfo=timezone.utc))
        table = client.issues[0]["body"].split("<!-- patina-flaky-ledger-state")[0]
        self.assertIn("Nothing has failed on master", table)
        self.assertEqual(len(client.posted), 1)

    def test_recurring_failures_rank_above_one_broken_matrix(self):
        entry = {"run": 1, "attempt": 1, "job": "linux", "job_id": 1, "sha": "a", "seed": None,
                 "at": "2026-12-05T00:00:00Z", "name": "one_merge", "on_pr": "passed"}
        repeated = entry | {"name": "recurring"}
        entries = [entry, entry | {"attempt": 2}, entry | {"job": "windows"}, repeated,
                   repeated | {"run": 2, "sha": "b"}, entry | {"at": "2026-09-01T00:00:00Z", "sha": "c"}]
        table = ledger.body({"runs": [], "entries": entries}, NOW).split("<!-- patina-flaky-ledger-state")[0]
        self.assertLess(table.index("| 2 | 2 | 2 | `recurring` |"), table.index("| 1 | 3 | 3 | `one_merge` |"))

    def test_journal_limits_and_the_window(self):
        old = {"run": 1, "attempt": 1, "job": "j", "job_id": 1, "sha": "c", "at": "2026-09-01T00:00:00Z",
               "pr": None, "on_pr": "no pull request", "kind": "test", "name": "old::test", "seed": None}
        many = [old | {"at": "2026-12-05T00:00:00Z", "name": f"t::{index:03d}" + "x" * 150} for index in range(150)]
        state = {"runs": [f"{index}:1" for index in range(150)], "entries": [old] + many}
        client = self.one([job(2, "coverage / coverage")], issues=[{"number": 7, "body": ledger.body(state, NOW)}])
        self.record(client)
        state = ledger.read_state(client.issues[0])
        names = {entry["name"] for entry in state["entries"]}
        self.assertNotIn("old::test", names, "entries older than 60 days are dropped")
        self.assertIn("live::soak_tests::seeded_soak_fresh_random_seed", names)
        self.assertEqual(len(state["runs"]), ledger.KEEP_RUNS)
        self.assertEqual(state["runs"][-1], "501:1")
        self.assertLessEqual(len(client.issues[0]["body"]), ledger.MAX_BODY)
        huge = [old | {"at": "2026-12-05T00:00:00Z", "name": f"t::{index:03d}" + "y" * 150} for index in range(400)]
        text = ledger.body({"runs": [], "entries": huge}, NOW)
        self.assertGreater(len(text), ledger.MAX_BODY)
        client = self.one([job(2, "coverage / coverage")], issues=[{"number": 7, "body": text}])
        self.record(client)
        self.assertLessEqual(len(client.issues[0]["body"]), ledger.MAX_BODY)
        entry = old | {"name": "recent::test", "at": "2026-12-10T00:00:00Z", "seed": "0x1", "on_pr": "passed"}
        body = ledger.body({"runs": [], "entries": [entry, entry | {"at": "2026-12-09T00:00:00Z", "seed": "0x2"},
                                                    entry | {"name": "stale::test", "at": "2026-11-01T00:00:00Z"}]}, NOW)
        table = body.split("<!-- patina-flaky-ledger-state")[0]
        self.assertIn("| 2 | 2 | `recent::test` |", table)
        self.assertIn("`0x1` `0x2`", table, "newest seed first")
        self.assertNotIn("stale::test", table)

    def test_the_comment_is_bounded(self):
        entries = [{"run": 501, "attempt": 1, "job": "j", "job_id": 1, "pr": 42, "on_pr": "passed",
                    "name": f"t::{index}" + "z" * 150, "seed": None, "detail": "d" * 200} for index in range(300)]
        text = ledger.comment(run(), entries)
        self.assertLessEqual(len(text), ledger.MAX_BODY + 50)
        self.assertIn(f"and {300 - ledger.COMMENT_ENTRIES} more", text)

    def test_refuses_untrusted_events_and_damaged_journals(self):
        client = self.one([job(2, "coverage / coverage")])
        with self.assertRaises(ValueError):
            ledger.record(client, self.environment | {"GITHUB_REF": "refs/heads/feature"}, read_log=LOGS.get, now=NOW)
        self.event(run(head_repository={"full_name": "someone/fork"}))
        with self.assertRaises(ValueError):
            self.record(client)
        self.event(run())
        with self.assertRaises(ValueError):
            self.record(self.one([job(2, "coverage / coverage")], issues=[{"number": 7, "body": ledger.MARKER}]))
        twice = [{"number": 7, "body": ledger.body({"runs": [], "entries": []}, NOW)}] * 2
        with self.assertRaises(ValueError):
            self.record(self.one([job(2, "coverage / coverage")], issues=twice))

    def test_log_reader_keeps_the_end_and_retries_all_but_expired_logs(self):
        with patch.object(ledger.subprocess, "run",
                          return_value=subprocess.CompletedProcess([], 1, b"", b"HTTP 410: Gone")) as command:
            self.assertEqual(ledger.job_log(5), "")
        argv = command.call_args.args[0]
        self.assertIn("--allow-escape-sequences", argv)
        self.assertEqual(argv[-1], f"repos/{ledger.REPOSITORY}/actions/jobs/5/logs")
        with patch.object(ledger.subprocess, "run",
                          return_value=subprocess.CompletedProcess([], 1, b"", b"HTTP 502: Bad Gateway")):
            with self.assertRaises(RuntimeError):
                ledger.job_log(5)
        with (patch.object(ledger, "MAX_LOG_BYTES", 8),
              patch.object(ledger.subprocess, "run",
                           return_value=subprocess.CompletedProcess([], 0, b"start...failures", b""))):
            self.assertEqual(ledger.job_log(5), "failures")

    def test_workflow_is_its_own_trusted_queue_with_least_privilege(self):
        workflow = (ROOT / ".github/workflows/flaky-ledger.yml").read_text()
        self.assertIn("group: flaky-test-ledger\n  cancel-in-progress: false", workflow)
        self.assertIn("python3 tools/ci/flaky-ledger.py", workflow)
        self.assertIn("ref: master", workflow)
        self.assertIn("persist-credentials: false", workflow)
        self.assertIn("branches: [master]", workflow)
        for permission in ("actions: read", "issues: write", "contents: read", "checks: read", "pull-requests: read"):
            self.assertIn(permission, workflow)
        for forbidden in ("actions: write", "contents: write", "actions/download-artifact", "head_sha"):
            self.assertNotIn(forbidden, workflow)
        self.assertNotIn("flaky-ledger", (ROOT / ".github/workflows/nightly-alert.yml").read_text())
        self.assertIn("python3 tools/ci/test-flaky-ledger.py", (ROOT / "tools/check.sh").read_text())


if __name__ == "__main__":
    unittest.main()
