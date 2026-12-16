#!/usr/bin/env python3
"""PR selection and aggregate failures use the same explicit validation plan."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
from pathlib import Path
import os
import re
import subprocess
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("validation", Path(__file__).with_name("validation-plan.py"))
v = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(v)


# The test is deliberately conservative about computed include paths: new forms
# need an explicit scanner case before they can silently embed documentation.
RUST_STRING = re.compile(r'r(?P<hash>\#{0,255})"(?P<raw>.*?)"(?P=hash)|"(?:\\.|[^"\\])*"', re.S)
RUST_CHAR = re.compile(r"'(?:\\(?:[nrt0\\'\"]|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\})|[^'\\\n])'")


def rust_without_comments(text):
    """Erase Rust trivia while retaining literals and offsets (nested blocks too)."""
    chunks, index = [], 0
    while index < len(text):
        literal = RUST_STRING.match(text, index) or RUST_CHAR.match(text, index)
        if literal:
            chunks.append(literal[0])
            index = literal.end()
        elif text.startswith("//", index):
            end = text.find("\n", index)
            end = len(text) if end < 0 else end
            chunks.append(" " * (end - index))
            index = end
        elif text.startswith("/*", index):
            start, depth = index, 1
            index += 2
            while depth and index < len(text):
                if text.startswith("/*", index):
                    depth += 1
                    index += 2
                elif text.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            if depth:
                raise AssertionError("unterminated Rust block comment")
            chunks.append(re.sub(r"[^\n]", " ", text[start:index]))
        else:
            chunks.append(text[index])
            index += 1
    return "".join(chunks)


def markdown_includes(source):
    text = rust_without_comments(source.read_text())
    for macro in re.finditer(r"\binclude_(?:str|bytes)\s*!\s*([({\[])", text):
        start, index = macro.end(), macro.end()
        closing = {"(": ")", "[": "]", "{": "}"}
        stack = [closing[macro[1]]]
        while stack and index < len(text):
            literal = RUST_STRING.match(text, index)
            if literal:
                index = literal.end()
                continue
            char = text[index]
            if char in closing:
                stack.append(closing[char])
            elif char in closing.values():
                if char != stack.pop():
                    raise AssertionError(f"{source}: mismatched include delimiter")
            index += 1
        if stack:
            raise AssertionError(f"{source}: unterminated include macro")
        expression = text[start:index - 1].strip().rstrip(",").strip()
        literal = RUST_STRING.fullmatch(expression)
        if literal:
            value = literal["raw"] if literal["raw"] is not None else expression[1:-1]
            if "\\" in value:
                raise AssertionError(f"{source}: escaped include path needs scanner support")
            if value.lower().endswith(".md"):
                yield (source.parent / value).resolve()
        elif re.search(r',\s*"[^"\\]*\.[A-Za-z0-9]+"\s*\)\s*$', expression) and not re.search(r"\.md\b", expression, re.I):
            # A computed prefix with a known non-Markdown suffix (e.g. OUT_DIR
            # simulator.entitlements) cannot embed a Markdown file.
            continue
        else:
            raise AssertionError(f"{source}: computed include path needs scanner support: {expression}")


REPOSITORY = "synthetic/repo"
MASTER_SHA, PARENT_SHA, HEAD_SHA, TREE = "1" * 40, "2" * 40, "3" * 40, "4" * 40
LINUX_CORE_STEPS = [{"name": "Validate the host tier", "conclusion": "success"},
                    {"name": v.CREDENTIALS_ON_HOST_STEP, "conclusion": "skipped"}]


def pr_run(identifier=900, attempt=1, **changes):
    return {"id": identifier, "run_attempt": attempt, "event": "pull_request", "path": v.WORKFLOW,
            "repository": {"full_name": REPOSITORY}, "head_repository": {"full_name": REPOSITORY},
            "status": "completed", "conclusion": "success", "head_sha": HEAD_SHA,
            "head_commit": {"id": HEAD_SHA, "tree_id": TREE},
            "created_at": f"2026-11-29T17:{identifier % 60:02}:00Z", **changes}


def pr_jobs():
    """Jobs of a ready PR run like 46289135936: Rust app change, no stress or credentials inputs."""
    names = ("plan", "helpers", "android / android-check", "host / host-tests (ubuntu-24.04, app)",
             "host / host-tests (macos-15)", "windows / windows (core)", "windows / windows (app)",
             "coverage / coverage", "smoke / build",
             "smoke / streams", "smoke / smoke (tablet, google_apis, pixel_tablet)",
             "smoke / smoke (tv, android-tv, tv_1080p)", "validation")
    jobs = [{"name": name, "conclusion": "success"} for name in names]
    jobs.append({"name": v.LINUX_CORE_JOB, "conclusion": "success", "steps": [dict(s) for s in LINUX_CORE_STEPS]})
    jobs += [{"name": name, "conclusion": "skipped"}
             for name in ("tools", "credentials", "ios", "fuzz", "stress", "packages", "windows-package",
                          "candidate", "seal-candidate", "matrix.context")]
    return jobs


class FakeGitHub:
    """Synthetic GitHub REST responses for reuse qualification; no network."""

    def __init__(self, master_sha=MASTER_SHA):
        self.master_sha = master_sha
        self.commit = {"sha": master_sha, "tree": {"sha": TREE}, "parents": [{"sha": PARENT_SHA}]}
        self.runs = [pr_run()]
        self.attempts = {}
        self.jobs = {}
        self.comparison = {"status": "ahead", "ahead_by": 4, "behind_by": 0}
        self.fail = None
        self.calls = []

    def __call__(self, path, paginate=False):
        self.calls.append(path)
        if self.fail and self.fail in path:
            raise OSError("synthetic GitHub API failure")
        prefix = f"repos/{REPOSITORY}/"
        assert path.startswith(prefix), path
        path = path[len(prefix):]
        if path == f"git/commits/{self.master_sha}":
            return self.commit
        if path.startswith("actions/workflows/validation.yml/runs?"):
            assert "event=pull_request" in path and "status=success" in path, path
            return {"workflow_runs": [run for run in self.runs if run["conclusion"] == "success"]}
        if path.startswith("compare/"):
            assert path == f"compare/{PARENT_SHA}...{HEAD_SHA}?per_page=1", path
            return self.comparison
        match = re.fullmatch(r"actions/runs/(\d+)/attempts/(\d+)(/jobs\?per_page=100)?", path)
        assert match, path
        identifier, attempt = int(match[1]), int(match[2])
        if match[3]:
            assert paginate
            return [{"jobs": self.jobs.get((identifier, attempt), pr_jobs())}]
        if (identifier, attempt) in self.attempts:
            return self.attempts[identifier, attempt]
        for run in self.runs:
            if (run["id"], run["run_attempt"]) == (identifier, attempt):
                return run
        raise OSError("synthetic HTTP 404")


def waived_jobs():
    """The run's jobs when its gate passed by waiving a macOS host job that never got a runner."""
    step = {"name": v.WAIVER_STEP, "conclusion": "success"}
    return [dict(job, steps=[*job.get("steps", []), step]) if job["name"] == "validation" else job for job in pr_jobs()]


class PullRequestReuse(unittest.TestCase):
    def setUp(self):
        self.github = FakeGitHub()

    def find(self):
        return v.find_reuse(MASTER_SHA, REPOSITORY, self.github)

    def test_identical_tree_reuses_exactly_the_lanes_the_ready_run_passed(self):
        reuse = self.find()
        # Like PR #489's run: Linux, coverage and smoke ran; stress, credentials and fuzz did not.
        self.assertEqual(reuse, {"run_id": 900, "attempt": 1, "head_sha": HEAD_SHA, "tree": TREE,
                                 "lanes": ["host-linux", "coverage", "smoke"]})
        plan = v.select([], "release", candidate_build=True, reuse=reuse)
        full = v.select([], "release", candidate_build=True)
        self.assertEqual({k: x for k, x in plan.items() if k not in ("reused", "coverage", "smoke", "credentials_on_host")},
                         {k: x for k, x in full.items() if k not in ("coverage", "smoke", "credentials_on_host")})
        self.assertEqual((plan["coverage"], plan["smoke"], plan["stress"], plan["fuzz"]),
                         (False, False, True, full["fuzz"]))
        # macOS still runs its full suite (and iOS on it); credentials move to their own job.
        self.assertEqual((plan["host"], plan["macos_host"], plan["ios_on_host"]), (True, "host", True))
        self.assertEqual((plan["credentials"], plan["credentials_on_host"]), (True, False))
        self.assertEqual(plan["candidate_build"], True)

    def test_a_run_that_waived_its_macos_host_job_is_no_evidence_for_master(self):
        self.github.jobs[900, 1] = waived_jobs()
        self.assertIsNone(self.find())
        # The recording step skipped (no waiver) leaves the run reusable.
        skipped = [dict(job, steps=[*job.get("steps", []), {"name": v.WAIVER_STEP, "conclusion": "skipped"}])
                   if job["name"] == "validation" else job for job in pr_jobs()]
        self.github.jobs[900, 1] = skipped
        self.assertIsNotNone(self.find())

    def test_tree_mismatch_or_untested_merge_never_qualifies(self):
        self.github.runs = [pr_run(head_commit={"id": HEAD_SHA, "tree_id": "5" * 40})]
        self.assertIsNone(self.find())
        self.assertFalse(any("/attempts/" in call for call in self.github.calls))
        # The listing may agree while the attempt does not.
        self.github = FakeGitHub()
        self.github.attempts[900, 1] = pr_run(head_commit={"id": HEAD_SHA, "tree_id": "5" * 40})
        self.assertIsNone(self.find())
        # A head behind master's previous tip was tested merged with an older base.
        for comparison in ({"status": "diverged", "behind_by": 1}, {"status": "behind", "behind_by": 2},
                           {"status": "ahead"}):
            with self.subTest(comparison=comparison):
                self.github = FakeGitHub()
                self.github.comparison = comparison
                self.assertIsNone(self.find())
        self.github = FakeGitHub()
        self.github.commit = {**self.github.commit, "parents": []}
        self.assertIsNone(self.find())

    def test_draft_failed_gate_fork_or_other_workflow_never_qualifies(self):
        def failed(name):
            return [dict(job, conclusion="failure") if job["name"] == name else job for job in pr_jobs()]
        cases = {
            "draft run fails its own gate": {"attempt": pr_run(conclusion="failure"), "jobs": failed("validation")},
            "failed gate despite a green run": {"jobs": failed("validation")},
            "failed change detection": {"jobs": failed("plan")},
            "missing helpers": {"jobs": [job for job in pr_jobs() if job["name"] != "helpers"]},
            "fork head": {"attempt": pr_run(head_repository={"full_name": "example/fork"})},
            "other repository": {"attempt": pr_run(repository={"full_name": "example/other"})},
            "push event": {"attempt": pr_run(event="push")},
            "other workflow": {"attempt": pr_run(path=".github/workflows/ci.yml")},
            "still running": {"attempt": pr_run(status="in_progress", conclusion=None)},
            "head commit mismatch": {"attempt": pr_run(head_commit={"id": "6" * 40, "tree_id": TREE})},
        }
        for name, case in cases.items():
            with self.subTest(name):
                self.github = FakeGitHub()
                if "attempt" in case:
                    self.github.attempts[900, 1] = case["attempt"]
                if "jobs" in case:
                    self.github.jobs[900, 1] = case["jobs"]
                self.assertIsNone(self.find())

    def test_reruns_use_the_latest_attempt_and_its_own_job_evidence(self):
        self.github.runs = [pr_run(attempt=2)]
        self.github.attempts[900, 1] = pr_run(conclusion="failure")
        reuse = self.find()
        self.assertEqual((reuse["attempt"], reuse["lanes"]), (2, ["host-linux", "coverage", "smoke"]))
        self.assertTrue(any(call.endswith("/attempts/2/jobs?per_page=100") for call in self.github.calls))
        # A lane missing from that attempt's job list is not reused, the rest still is.
        self.github.jobs[900, 2] = [job for job in pr_jobs() if job["name"] != "smoke / streams"]
        self.assertEqual(self.find()["lanes"], ["host-linux", "coverage"])
        self.github.jobs[900, 2] = [dict(job, conclusion="cancelled") if job["name"].startswith("smoke / smoke (tv")
                                    else job for job in pr_jobs()]
        self.assertEqual(self.find()["lanes"], ["host-linux", "coverage"])

    def test_partial_lane_coverage_maps_jobs_the_way_the_plan_names_lanes(self):
        jobs = [job for job in pr_jobs() if job["name"] not in ("stress", "coverage / coverage")]
        jobs.append({"name": "stress / memory", "conclusion": "success"})
        jobs.append({"name": "coverage", "conclusion": "skipped"})
        core = next(job for job in jobs if job["name"] == v.LINUX_CORE_JOB)
        core["steps"][1]["conclusion"] = "success"
        self.github.jobs[900, 1] = jobs
        self.assertEqual(self.find()["lanes"], ["host-linux", "smoke", "stress", "credentials"])
        # Only the Linux app part passed: Linux is not reused, nor the credentials it carried.
        self.github.jobs[900, 1] = [job for job in jobs if job["name"] != v.LINUX_CORE_JOB]
        self.assertEqual(self.find()["lanes"], ["smoke", "stress"])
        # The standalone credentials job counts too.
        self.github.jobs[900, 1] = [*pr_jobs(), {"name": "credentials / isolated-broker", "conclusion": "success"}]
        self.assertEqual(self.find()["lanes"], ["host-linux", "coverage", "smoke", "credentials"])
        # A run that passed none of the reusable lanes yields no reuse at all.
        self.github.jobs[900, 1] = [job for job in pr_jobs() if not job["name"].startswith(
            ("host / host-tests (ubuntu", "coverage /", "smoke /"))]
        self.assertIsNone(self.find())

    def test_newest_qualifying_run_wins_and_older_ones_are_a_fallback(self):
        self.github.runs = [pr_run(901), pr_run(902), pr_run(900)]
        self.assertEqual(self.find()["run_id"], 902)
        self.github.attempts[902, 1] = pr_run(902, head_repository={"full_name": "example/fork"})
        self.assertEqual(self.find()["run_id"], 901)

    def test_api_failure_or_disabled_switch_runs_every_lane(self):
        environment = {"REUSE_PR_RESULTS": "true", "HEAD_SHA": MASTER_SHA, "GITHUB_REPOSITORY": REPOSITORY}
        stderr = io.StringIO()
        with redirect_stderr(stderr):
            self.assertIsNotNone(v.lookup_reuse(environment, self.github))
            for failure in ("git/commits/", "workflows/", "runs/900/attempts/1", "/jobs?", "compare/"):
                with self.subTest(failure=failure):
                    self.github.fail = failure
                    self.assertIsNone(v.lookup_reuse(environment, self.github))
            self.github.fail = None
            for value in ("", "false", "1", "TRUE"):
                with self.subTest(value=value):
                    calls = len(self.github.calls)
                    self.assertIsNone(v.lookup_reuse({**environment, "REUSE_PR_RESULTS": value}, self.github))
                    self.assertEqual(len(self.github.calls), calls)
        self.assertIn("::warning::Not reusing pull request results", stderr.getvalue())

    def test_only_a_master_candidate_can_reuse_and_the_gate_checks_the_record(self):
        reuse = self.find()
        for tier, options in (("pr", {}), ("full", {}), ("release", {})):
            with self.subTest(tier=tier), self.assertRaises(ValueError):
                v.select([], tier, reuse=reuse, **options)
        for bad in ({**reuse, "lanes": []}, {**reuse, "lanes": ["windows"]}, {**reuse, "lanes": ["smoke", "coverage"]},
                    {**reuse, "run_id": "900"}, {**reuse, "tree": "short"}, {**reuse, "extra": 1}):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                v.select([], "release", candidate_build=True, reuse=bad)
        plan = v.select([], "release", candidate_build=True, reuse=reuse)
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(needs["credentials"]["result"], "success")
        self.assertEqual(v.gate(plan, needs), [])
        needs["credentials"]["result"] = "skipped"
        self.assertIn("selected credentials: skipped", v.gate(plan, needs))
        needs = Aggregate.successful_needs(plan)
        self.assertIn("only a master candidate can reuse pull request results",
                      v.gate({**plan, "tier": "full", "candidate_build": False}, needs))
        self.assertIn("a reused lane is still selected", v.gate({**plan, "coverage": True}, needs))
        self.assertIn("invalid reused pull request evidence", v.gate({**plan, "reused": {**reuse, "lanes": ["x"]}}, needs))
        # macOS evidence is still required with Linux reused.
        needs["host"]["outputs"].pop("macos-host-verified")
        self.assertIn("macOS host checks did not report success", v.gate(plan, needs))

    def test_recorded_reuse_is_requalified_before_it_is_trusted(self):
        reuse = self.find()
        self.assertEqual(v.verify_reuse(reuse, REPOSITORY, MASTER_SHA, self.github), reuse)
        for change in ({"head_sha": "7" * 40}, {"tree": "8" * 40}, {"attempt": 2},
                       {"lanes": ["host-linux", "coverage", "smoke", "stress"]}):
            with self.subTest(change=change), self.assertRaises((ValueError, OSError)):
                v.verify_reuse({**reuse, **change}, REPOSITORY, MASTER_SHA, self.github)
        self.github.attempts[900, 1] = pr_run(conclusion="failure")
        with self.assertRaisesRegex(ValueError, "no longer qualifies"):
            v.verify_reuse(reuse, REPOSITORY, MASTER_SHA, self.github)


HEAVY = ("host", "windows", "android", "packages", "windows-package", "coverage", "smoke", "stress", "ios", "credentials")


class IncrementalRepository:
    """A synthetic Git repository: master and one PR branch, driven by tests."""

    def __init__(self, directory):
        self.root = Path(directory)
        self.git("init", "-q", "-b", "master")
        self.commit({"CHANGELOG.md": "# Changelog\n\n- base entry\n\n\n\n\n\n- older entry\n",
                     "crates/iptv-core/src/pr.rs": "pub fn pr() {}\n",
                     "crates/iptv-core/src/master.rs": "pub fn master() {}\n",
                     "tools/ci/validation-plan.py": "# synthetic planner\n"}, "base")
        self.git("checkout", "-q", "-b", "feature")
        self.commit({"CHANGELOG.md": "# Changelog\n\n- PR entry\n- base entry\n\n\n\n\n\n- older entry\n",
                     "crates/iptv-core/src/pr.rs": "pub fn pr() { /* PR change */ }\n"}, "PR change")
        self.ready_head = self.sha()

    def git(self, *arguments):
        environment = {**os.environ, "GIT_AUTHOR_NAME": "Synthetic", "GIT_AUTHOR_EMAIL": "synthetic@example.test",
                       "GIT_COMMITTER_NAME": "Synthetic", "GIT_COMMITTER_EMAIL": "synthetic@example.test",
                       "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        return subprocess.run(["git", *arguments], cwd=self.root, env=environment, check=True,
                              capture_output=True, text=True).stdout.strip()

    def sha(self, ref="HEAD"):
        return self.git("rev-parse", ref)

    def commit(self, files, message):
        for path, text in files.items():
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.sha()

    def on_master(self, files):
        self.git("checkout", "-q", "master")
        self.commit(files, "master change")
        self.git("checkout", "-q", "feature")

    def merge_master(self, resolution=None):
        try:
            self.git("merge", "-q", "--no-ff", "--no-commit", "master")
        except subprocess.CalledProcessError:
            if resolution is None:
                raise
        for path, text in (resolution or {}).items():
            (self.root / path).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "Merge master")


class IncrementalGitHub:
    """Synthetic GitHub REST responses for the PR's earlier runs; no network."""

    def __init__(self, head_sha, number=7):
        self.runs = [pr_run(950, head_sha=head_sha, head_branch="feature", pull_requests=[{"number": number}],
                            head_commit={"id": head_sha, "tree_id": TREE})]
        self.jobs = {}
        self.fail = None
        self.calls = []

    def __call__(self, path, paginate=False):
        self.calls.append(path)
        if self.fail and self.fail in path:
            raise OSError("synthetic GitHub API failure")
        path = path.removeprefix(f"repos/{REPOSITORY}/")
        if path.startswith("actions/workflows/validation.yml/runs?"):
            assert all(part in path for part in ("event=pull_request", "branch=feature", "per_page=100")), path
            assert "status=" not in path, path
            return {"workflow_runs": list(self.runs)}
        match = re.fullmatch(r"actions/runs/(\d+)/attempts/(\d+)(/jobs\?per_page=100)?", path)
        assert match, path
        key = int(match[1]), int(match[2])
        if match[3]:
            return [{"jobs": self.jobs.get(key, pr_jobs())}]
        return next(run for run in self.runs if (run["id"], run["run_attempt"]) == key)


class IncrementalPlan(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = IncrementalRepository(directory.name)
        self.github = IncrementalGitHub(self.repo.ready_head)
        self.stderr = io.StringIO()

    def environment(self, **changes):
        return {"INCREMENTAL_PR_PLAN": "true", "EVENT": "pull_request", "PR_ACTION": "synchronize",
                "GITHUB_REPOSITORY": REPOSITORY, "HEAD_REPOSITORY": REPOSITORY, "PR_NUMBER": "7",
                "HEAD_REF": "feature", "BASE_SHA": self.repo.sha("master"), "HEAD_SHA": self.repo.sha(), **changes}

    def lookup(self, **changes):
        with redirect_stderr(self.stderr):
            return v.lookup_incremental(self.environment(**changes), self.github, self.repo.root)

    def plan(self, **changes):
        record = self.lookup(**changes)
        self.assertIsNotNone(record, self.stderr.getvalue())
        return record, v.select(record["paths"], incremental=record)

    def assert_whole_pr(self, reason, **changes):
        self.assertIsNone(self.lookup(**changes))
        self.assertIn(reason, self.stderr.getvalue())

    def test_changelog_only_merge_from_master_plans_no_heavy_lanes(self):
        self.repo.on_master({"CHANGELOG.md": "# Changelog\n\n- master entry\n- base entry\n\n\n\n\n\n- older entry\n",
                             "crates/iptv-core/src/master.rs": "pub fn master() { /* master */ }\n"})
        self.repo.merge_master({"CHANGELOG.md": "# Changelog\n\n- PR entry\n- master entry\n- base entry\n\n\n\n\n\n- older entry\n"})
        record, plan = self.plan()
        self.assertEqual(record, {"run_id": 950, "attempt": 1, "head_sha": self.repo.ready_head, "paths": ["CHANGELOG.md"]})
        self.assertEqual({lane: plan[lane] for lane in HEAVY}, dict.fromkeys(HEAVY, False))
        self.assertEqual((plan["fuzz"], plan["macos_host"], plan["incremental"]), ([], "skip", record))
        # The whole PR diff would have re-planned its Rust lanes.
        self.assertTrue(v.select(["CHANGELOG.md", "crates/iptv-core/src/pr.rs"])["host"])
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])
        self.assertIn("Planning from ready run 950", self.stderr.getvalue())

    def test_a_ready_run_that_waived_its_macos_host_job_is_not_planned_from(self):
        self.repo.commit({"crates/iptv-core/src/pr.rs": "pub fn pr() { /* PR fixup */ }\n"}, "fixup")
        self.assertIsNotNone(self.lookup())
        self.github.jobs[950, 1] = waived_jobs()
        self.assertIsNone(self.lookup())

    def test_rust_edit_after_a_green_run_plans_its_lanes(self):
        self.repo.commit({"crates/iptv-core/src/pr.rs": "pub fn pr() { /* PR fixup */ }\n"}, "fixup")
        record, plan = self.plan()
        self.assertEqual(record["paths"], ["crates/iptv-core/src/pr.rs"])
        self.assertEqual(plan, v.select(["crates/iptv-core/src/pr.rs"]) | {"incremental": record})
        self.assertTrue(all(plan[lane] for lane in ("host", "windows", "android")))

    def test_master_side_rust_only_plans_no_lanes(self):
        self.repo.on_master({"crates/iptv-core/src/master.rs": "pub fn master() { /* master */ }\n"})
        self.repo.merge_master()
        record, plan = self.plan()
        self.assertEqual(record["paths"], [])
        self.assertEqual({lane: plan[lane] for lane in HEAVY}, dict.fromkeys(HEAVY, False))

    def test_a_file_both_sides_changed_plans_its_lanes(self):
        # Master changes a file the PR changes; the merged combination is untested.
        self.repo.on_master({"crates/iptv-core/src/pr.rs": "pub fn pr() {}\npub fn added_on_master() {}\n"})
        self.repo.merge_master({"crates/iptv-core/src/pr.rs": "pub fn pr() { /* PR change */ }\npub fn added_on_master() {}\n"})
        record, plan = self.plan()
        self.assertEqual(record["paths"], ["crates/iptv-core/src/pr.rs"])
        self.assertTrue(plan["host"])

    def test_force_push_or_rebase_plans_the_whole_pr(self):
        self.repo.git("reset", "-q", "--hard", "master")
        self.repo.commit({"crates/iptv-core/src/pr.rs": "pub fn pr() { /* rewritten */ }\n"}, "rewritten")
        self.assert_whole_pr("is not an ancestor")

    def test_no_earlier_ready_run_plans_the_whole_pr(self):
        self.github.runs = []
        self.assert_whole_pr("No earlier ready run qualified")
        self.github = IncrementalGitHub(self.repo.ready_head, number=8)
        self.assert_whole_pr("No earlier ready run qualified")

    def test_a_draft_or_otherwise_unqualified_earlier_run_plans_the_whole_pr(self):
        def failed(name):
            return [dict(job, conclusion="failure") if job["name"] == name else job for job in pr_jobs()]
        run = self.github.runs[0]
        cases = {
            "draft run fails its own gate": ({}, failed("validation")),
            "failed change detection": ({}, failed("plan")),
            "missing helpers": ({}, [job for job in pr_jobs() if job["name"] != "helpers"]),
            "fork head": ({"head_repository": {"full_name": "example/fork"}}, None),
            "other workflow": ({"path": ".github/workflows/ci.yml"}, None),
            "other pull request": ({"pull_requests": [{"number": 8}]}, None),
            "push event": ({"event": "push"}, None),
            "still running": ({"status": "in_progress"}, None),
        }
        for name, (changes, jobs) in cases.items():
            with self.subTest(name):
                self.github.runs = [{**run, **changes}]
                self.github.jobs = {(950, 1): jobs} if jobs else {}
                self.assert_whole_pr("No earlier ready run qualified")

    def test_planning_inputs_changed_on_either_side_plan_the_whole_pr(self):
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner v2\n"})
        self.repo.merge_master()
        self.assert_whole_pr("planning inputs changed since ready run 950: tools/ci/validation-plan.py")

    def test_contract_change_on_master_without_a_merge_plans_the_whole_pr(self):
        # H1 passed; master then changes a planning input; H2 adds only CHANGELOG.md
        # without merging master. Both merge bases are the old fork point, but this
        # run tests the PR merged with the new base, which has the new contract.
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner v2\n"})
        self.repo.commit({"CHANGELOG.md": "# Changelog\n\n- PR entry\n- another PR entry\n"}, "docs only")
        self.assertEqual(self.repo.git("merge-base", "master", "HEAD"), self.repo.git("merge-base", "master", self.repo.ready_head))
        self.assert_whole_pr("planning inputs changed since ready run 950: tools/ci/validation-plan.py")

    def test_a_reverted_contract_change_on_master_still_plans_the_whole_pr(self):
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner v2\n"})
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner\n"})
        self.repo.commit({"CHANGELOG.md": "# Changelog\n\n- PR entry\n- another PR entry\n"}, "docs only")
        self.assert_whole_pr("planning inputs changed since ready run 950: tools/ci/validation-plan.py")

    def test_a_contract_edit_only_in_a_master_merge_commit_plans_the_whole_pr(self):
        # Neither merged branch edits the planner; only the merge commit's result does.
        repo = self.repo
        repo.git("checkout", "-q", "-b", "topic", "master")
        repo.commit({"crates/iptv-core/src/master.rs": "pub fn master() { /* topic */ }\n"}, "topic change")
        repo.git("checkout", "-q", "master")
        repo.commit({"crates/iptv-core/src/other.rs": "pub fn other() {}\n"}, "master change")
        repo.git("merge", "-q", "--no-ff", "--no-commit", "topic")
        (repo.root / "tools/ci/validation-plan.py").write_text("# synthetic planner edited in the merge\n")
        repo.git("add", "-A")
        repo.git("commit", "-q", "-m", "Merge topic")
        # Plain `git log --name-only` shows no files for the merge commit.
        since = repo.git("merge-base", "master", repo.ready_head)
        self.assertNotIn("tools/ci/validation-plan.py", repo.git("log", "--format=", "--name-only", f"{since}..master"))
        repo.git("checkout", "-q", "feature")
        repo.commit({"CHANGELOG.md": "# Changelog\n\n- PR entry\n- another PR entry\n"}, "docs only")
        self.assert_whole_pr("planning inputs changed since ready run 950: tools/ci/validation-plan.py")

    def test_switch_events_forks_and_api_errors_plan_the_whole_pr(self):
        self.repo.commit({"CHANGELOG.md": "# Changelog\n\n- edited\n"}, "docs")
        self.assertEqual(self.plan()[0]["paths"], ["CHANGELOG.md"])
        for changes in ({"INCREMENTAL_PR_PLAN": ""}, {"INCREMENTAL_PR_PLAN": "TRUE"}, {"EVENT": "push"},
                        {"PR_ACTION": "opened"}, {"PR_ACTION": "edited"}):
            with self.subTest(changes=changes):
                calls = len(self.github.calls)
                self.assertIsNone(self.lookup(**changes))
                self.assertEqual(len(self.github.calls), calls)
        for action in ("ready_for_review", "reopened"):
            with self.subTest(action=action):
                self.assertIsNotNone(self.lookup(PR_ACTION=action))
        self.assert_whole_pr("comes from a fork", HEAD_REPOSITORY="example/fork")
        for failure in ("workflows/", "/attempts/1", "/jobs?"):
            with self.subTest(failure=failure):
                self.github.fail = failure
                self.assert_whole_pr("synthetic GitHub API failure")
        self.github.fail = None
        self.assert_whole_pr("Planning the whole pull request", HEAD_SHA="9" * 40)

    def test_patch_delta_compares_each_paths_pr_side_change(self):
        base, head = {"a.rs": "1", "b.md": "1", "c.rs": "1"}, {"a.rs": "2", "b.md": "2", "c.rs": "1"}
        # The same patch on a newer base: nothing to re-plan except master's c.rs, which the PR never touches.
        self.assertEqual(v.patch_delta(base, head, {**base, "c.rs": "3"}, {**head, "c.rs": "3"}), ([], {"c.rs"}))
        # A reverted PR change counts; so does a new file.
        self.assertEqual(v.patch_delta(base, head, base, {**head, "a.rs": "1", "d.rs": "1"})[0], ["a.rs", "d.rs"])

    def test_the_record_is_checked_where_it_is_trusted(self):
        record = {"run_id": 950, "attempt": 1, "head_sha": "a" * 40, "paths": ["CHANGELOG.md"]}
        plan = v.select(["CHANGELOG.md"], incremental=record)
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(v.gate(plan, needs), [])
        for bad in ({**record, "paths": ["b", "a"]}, {**record, "run_id": "950"}, {**record, "head_sha": "short"},
                    {**record, "extra": 1}, {**record, "paths": [""]}):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    v.select(bad["paths"] if isinstance(bad.get("paths"), list) else [], incremental=bad)
                self.assertIn("invalid earlier ready run evidence", v.gate({**plan, "incremental": bad}, needs))
        with self.assertRaises(ValueError):
            v.select(["crates/iptv-core/src/pr.rs"], incremental=record)
        with self.assertRaises(ValueError):
            v.select([], "full", incremental=record)
        self.assertIn("only pull request validation can plan from an earlier ready run",
                      v.gate({**plan, "tier": "full"}, needs))


def draft_jobs(**conclusions):
    """Jobs of a draft run like 46356517947: Rust change, deferred lanes skipped, the gate failed on purpose."""
    host_steps = [{"name": v.HOST_TIER_STEP, "conclusion": "success"}]
    jobs = [{"name": "plan", "conclusion": "success"}, {"name": "helpers", "conclusion": "success"},
            {"name": "android / android-check", "conclusion": "success"},
            {"name": "android / android-packaging", "conclusion": "skipped"},
            {"name": "windows / windows (core)", "conclusion": "success"},
            {"name": "windows / windows (app)", "conclusion": "success"},
            {"name": v.LINUX_CORE_JOB, "conclusion": "success",
             "steps": [*host_steps, {"name": v.CREDENTIALS_ON_HOST_STEP, "conclusion": "skipped"}]},
            {"name": "host / host-tests (ubuntu-24.04, app)", "conclusion": "success", "steps": host_steps},
            {"name": v.MACOS_HOST_JOB, "conclusion": "success",
             "steps": [*host_steps, {"name": v.IOS_ON_HOST_STEP, "conclusion": "skipped"}]},
            {"name": "validation", "conclusion": "failure"}]
    jobs += [{"name": name, "conclusion": "skipped"}
             for name in ("tools", "fuzz", "ios", "stress", "packages", "credentials", "windows-package",
                          "coverage", "candidate", "smoke", "matrix.context", "seal-candidate")]
    return [dict(job, conclusion=conclusions.get(job["name"], job["conclusion"])) for job in jobs]


class DraftGitHub:
    """Synthetic GitHub REST responses for a PR's earlier runs at one commit; no network."""

    def __init__(self, head_sha, number=7):
        self.head_sha = head_sha
        self.runs = [pr_run(960, head_sha=head_sha, head_branch="feature", pull_requests=[{"number": number}],
                            conclusion="failure", head_commit={"id": head_sha, "tree_id": TREE})]
        self.jobs = {}
        self.details = {}
        # Readings of a run by id that still show it in progress (it is being cancelled).
        self.settling = 0
        self.fail = None
        self.calls = []

    def __call__(self, path, paginate=False):
        self.calls.append(path)
        if self.fail and self.fail in path:
            raise OSError("synthetic GitHub API failure")
        path = path.removeprefix(f"repos/{REPOSITORY}/")
        if path.startswith("actions/workflows/validation.yml/runs?"):
            # GitHub's status-filtered list has left out a finished run (#617): never filter by it.
            assert all(part in path for part in ("event=pull_request", "branch=feature",
                                                 f"head_sha={self.head_sha}")) and "status=" not in path, path
            # A run being cancelled is listed as still in progress.
            return {"workflow_runs": [{**run, "status": "in_progress", "conclusion": None} if self.settling else run
                                      for run in self.runs]}
        match = re.fullmatch(r"actions/runs/(\d+)(?:/attempts/(\d+)/jobs\?per_page=100)?", path)
        assert match, path
        if match[2]:
            assert paginate
            return [{"jobs": self.jobs.get((int(match[1]), int(match[2])), draft_jobs())}]
        run = next(run for run in self.runs if run["id"] == int(match[1]))
        if self.settling:
            self.settling -= 1
            return {**run, **self.details, "status": "in_progress", "conclusion": None}
        return {**run, **self.details}


class DraftReadyReuse(unittest.TestCase):
    APP = "crates/iptv-app/src/ready.rs"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = IncrementalRepository(directory.name)
        self.github = DraftGitHub(self.repo.ready_head)
        self.stderr = io.StringIO()
        self.slept = []

    def environment(self, **changes):
        return {"DRAFT_READY_REUSE": "true", "EVENT": "pull_request", "PR_ACTION": "ready_for_review",
                "DRAFT": "false", "GITHUB_REPOSITORY": REPOSITORY, "HEAD_REPOSITORY": REPOSITORY,
                "PR_NUMBER": "7", "HEAD_REF": "feature", "GITHUB_RUN_ID": "970",
                "BASE_SHA": self.repo.sha("master"), "HEAD_SHA": self.repo.sha(), **changes}

    def lookup(self, **changes):
        with redirect_stderr(self.stderr):
            return v.lookup_draft_reuse(self.environment(**changes), self.github, self.repo.root, self.slept.append)

    def paths(self):
        return self.repo.git("diff", "--name-only", f"{self.repo.sha('master')}...HEAD").split()

    def plan(self, **changes):
        record = self.lookup(**changes)
        self.assertIsNotNone(record, self.stderr.getvalue())
        return record, v.select(self.paths(), draft_reuse=record)

    def assert_runs_everything(self, reason, **changes):
        self.assertIsNone(self.lookup(**changes))
        self.assertIn(reason, self.stderr.getvalue())

    def test_marking_ready_runs_only_what_the_draft_deferred(self):
        record, plan = self.plan()
        self.assertEqual(record, {"run_id": 960, "attempt": 1, "head_sha": self.repo.ready_head,
                                  "lanes": ["host-linux", "macos-host", "windows", "android"]})
        whole = v.select(self.paths())
        draft = v.select(self.paths(), draft=True)
        self.assertTrue(whole["host"] and whole["windows"] and whole["android"])
        self.assertEqual((plan["host"], plan["windows"], plan["android"], plan["macos_host"]), (False, False, False, "skip"))
        # Every lane the draft deferred still runs, exactly as a whole-PR plan selects it.
        # (Windows is the exception here only because this fixture's draft run, from before drafts
        # deferred it, ran and passed it; `test_a_draft_no_longer_runs_windows_...` covers the new rule.)
        for lane in v.DRAFT_DEFERRED:
            if lane != "windows":
                self.assertEqual(plan[lane], whole[lane], lane)
        self.assertEqual(draft["deferred"], [lane for lane in (*v.DRAFT_DEFERRED, "fuzz") if whole[lane]])
        self.assertEqual(plan["fuzz"], whole["fuzz"])
        self.assertEqual(plan["draft_reused"], record)
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])
        self.assertIn("Draft run 960 attempt 1 passed this commit", self.stderr.getvalue())

    def test_an_app_change_reruns_macos_host_checks_with_the_harness(self):
        self.repo.commit({self.APP: "pub fn ready() {}\n"}, "app change")
        self.github = DraftGitHub(self.repo.sha())
        record, plan = self.plan()
        self.assertTrue(plan["macos_app"])
        self.assertEqual(plan["draft_reused"]["lanes"], ["host-linux", "windows", "android"])
        self.assertIn("macos-host", record["lanes"])
        # The host job runs its macOS part only: ci.yml skips Linux for host-linux.
        self.assertEqual((plan["host"], plan["macos_host"]), (True, "host"))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_only_units_whose_jobs_all_passed_are_reused(self):
        cases = {
            "windows / windows (core)": ("failure", "windows"),
            "windows / windows (app)": ("cancelled", "windows"),
            "android / android-check": ("cancelled", "android"),
            "host / host-tests (ubuntu-24.04, app)": ("failure", "host-linux"),
            v.MACOS_HOST_JOB: ("cancelled", "macos-host"),
        }
        for name, (conclusion, unit) in cases.items():
            with self.subTest(name):
                self.github.jobs = {(960, 1): draft_jobs(**{name: conclusion})}
                record = self.lookup()
                self.assertNotIn(unit, record["lanes"])
                self.assertEqual(len(record["lanes"]), 3)
        # A required job missing, duplicated, or without its host step is not proof.
        jobs = draft_jobs()
        cases = {
            "missing": [job for job in jobs if job["name"] != "windows / windows (app)"],
            "duplicated": [*jobs, {"name": "windows / windows (core)", "conclusion": "success"}],
            "unexpected job": [*jobs, {"name": "windows / other", "conclusion": "failure"}],
            "no host step": [dict(job, steps=[]) if job["name"] == v.MACOS_HOST_JOB else job for job in jobs],
        }
        for name, listed in cases.items():
            with self.subTest(name):
                self.assertEqual(len({unit for unit in v.DRAFT_REUSABLE if v.draft_covered(unit, listed)}), 3)
        self.assertFalse(v.draft_covered("windows", [{"name": "windows / windows", "conclusion": "success"}]))

    def test_collocated_credentials_and_ios_need_their_own_passed_step(self):
        jobs = draft_jobs()
        self.assertFalse(v.draft_covered("credentials", jobs))
        self.assertFalse(v.draft_covered("ios", jobs))
        passed = [dict(job, steps=[{**step, "conclusion": "success"} for step in job["steps"]]) if "steps" in job else job
                  for job in jobs]
        self.assertTrue(v.draft_covered("credentials", passed))
        self.assertTrue(v.draft_covered("ios", passed))
        standalone = [*jobs, {"name": "ios / compile", "conclusion": "success"},
                      {"name": "credentials / isolated-broker", "conclusion": "failure"}]
        self.assertTrue(v.draft_covered("ios", standalone))
        self.assertFalse(v.draft_covered("credentials", standalone))
        # A reused unit is dropped from the plan, and the gate expects no host evidence for it.
        record = {"run_id": 960, "attempt": 1, "head_sha": "a" * 40, "lanes": ["windows", "ios", "credentials"]}
        plan = v.select([".github/actions/setup/action.yml"], draft_reuse=record)
        self.assertEqual((plan["ios"], plan["ios_on_host"], plan["credentials"], plan["credentials_on_host"]),
                         (False, False, False, False))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_unqualified_or_older_runs_are_never_used(self):
        run = self.github.runs[0]
        cases = {
            "cancelled before change detection finished": ({"conclusion": "cancelled"},
                                                           draft_jobs(plan="cancelled")),
            "cancelled before helpers finished": ({"conclusion": "cancelled"}, draft_jobs(helpers="cancelled")),
            "timed out": ({"conclusion": "timed_out"}, None),
            "gate cancelled": ({}, draft_jobs(validation="cancelled")),
            "failed change detection": ({}, draft_jobs(plan="failure")),
            "failed helpers": ({}, draft_jobs(helpers="failure")),
            "fork head": ({"head_repository": {"full_name": "example/fork"}}, None),
            "other workflow": ({"path": ".github/workflows/ci.yml"}, None),
            "other pull request": ({"pull_requests": [{"number": 8}]}, None),
            "other branch": ({"head_branch": "other"}, None),
            "other commit": ({"head_sha": "9" * 40}, None),
            "push event": ({"event": "push"}, None),
            "this run": ({"id": 970}, None),
            "a later run": ({"id": 975}, None),
        }
        for name, (changes, jobs) in cases.items():
            with self.subTest(name):
                self.github.runs = [{**run, **changes}]
                self.github.jobs = {(changes.get("id", 960), 1): jobs} if jobs else {}
                self.assert_runs_everything("No earlier run at this commit qualified")
        # The run itself is re-read: its latest attempt must still be this commit's.
        self.github.runs, self.github.jobs = [run], {}
        for changes in ({"head_sha": "9" * 40}, {"status": "in_progress"}, {"run_attempt": 0}):
            with self.subTest(details=changes):
                self.github.details = changes
                self.assert_runs_everything("No earlier run at this commit qualified")
        self.github.details = {}
        # The newest earlier run decides, even when an older one would qualify.
        self.github.runs = [run, {**run, "id": 965, "created_at": "2026-11-29T18:00:00Z", "conclusion": "cancelled"}]
        self.github.jobs = {(965, 1): draft_jobs(plan="cancelled")}
        self.assert_runs_everything("No earlier run at this commit qualified")
        # A newer run that is not completed is still the one that decides.
        self.github.runs = [run, {**run, "id": 965, "created_at": "2026-11-29T18:00:00Z", "status": "queued",
                                  "conclusion": None}]
        self.assert_runs_everything("No earlier run at this commit qualified")
        # The latest attempt's jobs are the evidence.
        self.github.runs = [{**run, "run_attempt": 2}]
        self.github.jobs = {(960, 1): draft_jobs(), (960, 2): draft_jobs(**{"windows / windows (app)": "failure"})}
        self.assertNotIn("windows", self.lookup()["lanes"])

    def test_a_run_cancelled_by_marking_ready_keeps_the_units_that_finished(self):
        # Like #611: marked ready 32 minutes into the draft run, with only Windows still running.
        run = {**self.github.runs[0], "conclusion": "cancelled"}
        stopped = {"windows / windows (app)": "cancelled", "validation": "failure", "matrix.context": "cancelled",
                   "seal-candidate": "cancelled"}
        self.github.runs, self.github.jobs = [run], {(960, 1): draft_jobs(**stopped)}
        record, plan = self.plan()
        self.assertEqual(record["lanes"], ["host-linux", "macos-host", "android"])
        self.assertEqual((plan["host"], plan["android"], plan["macos_host"]), (False, False, "skip"))
        self.assertTrue(plan["windows"])
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])
        # The aggregate may itself have been stopped, or never started.
        for aggregate in ("cancelled", "skipped"):
            with self.subTest(aggregate=aggregate):
                self.github.jobs = {(960, 1): draft_jobs(**{**stopped, "validation": aggregate})}
                self.assertEqual(self.lookup()["lanes"], ["host-linux", "macos-host", "android"])
        self.github.jobs = {(960, 1): [job for job in draft_jobs(**stopped) if job["name"] != "validation"]}
        self.assertEqual(self.lookup()["lanes"], ["host-linux", "macos-host", "android"])
        # One job of a unit stopped, skipped or never created: that unit runs again.
        for conclusion in ("cancelled", "skipped"):
            with self.subTest(core=conclusion):
                self.github.jobs = {(960, 1): draft_jobs(**stopped, **{v.LINUX_CORE_JOB: conclusion})}
                self.assertEqual(self.lookup()["lanes"], ["macos-host", "android"])
        self.github.jobs = {(960, 1): [job for job in draft_jobs(**stopped) if job["name"] != "android / android-check"]}
        self.assertEqual(self.lookup()["lanes"], ["host-linux", "macos-host"])
        # A host job cut before its host tier step is not proof, whatever its conclusion says.
        self.github.jobs = {(960, 1): [dict(job, steps=[]) if job["name"] == v.MACOS_HOST_JOB else job
                                       for job in draft_jobs(**stopped)]}
        self.assertEqual(self.lookup()["lanes"], ["host-linux", "android"])
        # A collocated check counts only through its own passed step.
        self.github.jobs = {(960, 1): draft_jobs(**stopped)}
        self.assertNotIn("ios", self.lookup()["lanes"])
        self.assertNotIn("credentials", self.lookup()["lanes"])
        # Nothing finished: everything runs.
        self.github.jobs = {(960, 1): draft_jobs(**{name: "cancelled" for name in (
            "windows / windows (app)", "android / android-check", v.LINUX_CORE_JOB, v.MACOS_HOST_JOB,
            "host / host-tests (ubuntu-24.04, app)", "validation")})}
        self.assert_runs_everything("No earlier run at this commit qualified")

    def test_the_lookup_waits_for_the_run_this_one_is_cancelling(self):
        # The list shows the draft run still in progress; reading it by id shows it settle.
        self.github.runs = [{**self.github.runs[0], "conclusion": "cancelled"}]
        self.github.jobs = {(960, 1): draft_jobs(**{"windows / windows (app)": "cancelled", "validation": "cancelled"})}
        self.github.settling = 3
        record = self.lookup()
        self.assertEqual(record["lanes"], ["host-linux", "macos-host", "android"])
        self.assertEqual(self.slept, [v.DRAFT_RUN_SETTLE_SECONDS] * 3)
        listing = next(call for call in self.github.calls if "workflows/validation.yml/runs?" in call)
        self.assertNotIn("status=", listing)
        # A finished run costs no wait.
        self.slept.clear()
        self.assertIsNotNone(self.lookup())
        self.assertEqual(self.slept, [])
        # A run that never settles is given up on, and every lane runs.
        self.github.settling = 10 ** 6
        self.assert_runs_everything("No earlier run at this commit qualified")
        self.assertEqual(self.slept, [v.DRAFT_RUN_SETTLE_SECONDS] * v.DRAFT_RUN_SETTLE_POLLS)
        # Slow answers from GitHub spend the same budget: the clock ends the wait too.
        self.slept.clear()
        clock = iter(range(0, 10 ** 6, 100))
        with mock.patch.object(v.time, "monotonic", lambda: next(clock)):
            self.assert_runs_everything("No earlier run at this commit qualified")
        self.assertEqual(self.slept, [v.DRAFT_RUN_SETTLE_SECONDS])
        # An API error while waiting runs every lane.
        self.github.settling, self.github.fail = 0, "runs/960"
        self.assert_runs_everything("synthetic GitHub API failure")

    def test_a_plan_that_adds_the_advisory_check_does_not_trust_a_whole_pr_draft(self):
        # An earlier ready run tested a changed lockfile; the head puts it back and changes Rust.
        whole, since_ready = ["crates/iptv-core/src/pr.rs"], ["Cargo.lock", "crates/iptv-core/src/pr.rs"]
        self.assertFalse(v.select(whole)["advisories"])
        self.assertTrue(v.select(since_ready)["advisories"])
        self.assertTrue(v.advisories_unproven(whole, since_ready))
        for same in (whole, since_ready, ["deny.toml"]):
            self.assertFalse(v.advisories_unproven(same, same))
        # A draft that ran the check proves it for a plan that does not need it.
        self.assertFalse(v.advisories_unproven(since_ready, whole))

    def test_master_changes_to_the_contract_or_the_prs_files_rerun_everything(self):
        self.repo.on_master({"crates/iptv-core/src/master.rs": "pub fn master() { /* master */ }\n"})
        self.assertIsNotNone(self.lookup(), self.stderr.getvalue())
        self.repo.on_master({"crates/iptv-core/src/pr.rs": "pub fn pr() {}\npub fn added_on_master() {}\n"})
        self.assert_runs_everything("master changed files this pull request changes: crates/iptv-core/src/pr.rs")
        self.setUp()
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner v2\n"})
        self.repo.on_master({"tools/ci/validation-plan.py": "# synthetic planner\n"})
        self.assert_runs_everything("planning inputs changed on master since run 960: tools/ci/validation-plan.py")

    def test_switch_events_forks_and_api_errors_run_everything(self):
        for changes in ({"DRAFT_READY_REUSE": ""}, {"DRAFT_READY_REUSE": "TRUE"}, {"EVENT": "push"},
                        {"PR_ACTION": "synchronize"}, {"PR_ACTION": "opened"}, {"PR_ACTION": "reopened"},
                        {"DRAFT": "true"}):
            with self.subTest(changes=changes):
                calls = len(self.github.calls)
                self.assertIsNone(self.lookup(**changes))
                self.assertEqual(len(self.github.calls), calls)
        self.assert_runs_everything("comes from a fork", HEAD_REPOSITORY="example/fork")
        for failure in ("workflows/", "runs/960", "/jobs?"):
            with self.subTest(failure=failure):
                self.github.fail = failure
                self.assert_runs_everything("synthetic GitHub API failure")
        self.github.fail = None
        self.assertIsNotNone(self.lookup())

    def test_the_record_is_checked_where_it_is_trusted(self):
        record = {"run_id": 960, "attempt": 1, "head_sha": "a" * 40, "lanes": ["host-linux", "windows"]}
        plan = v.select(["crates/iptv-core/src/pr.rs"], draft_reuse=record)
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(v.gate(plan, needs), [])
        for bad in ({**record, "lanes": ["windows", "host-linux"]}, {**record, "lanes": []}, {**record, "lanes": ["fuzz"]},
                    {**record, "run_id": "960"}, {**record, "head_sha": "short"}, {**record, "extra": 1}):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    v.select(["crates/iptv-core/src/pr.rs"], draft_reuse=bad)
                self.assertIn("invalid draft run evidence", v.gate({**plan, "draft_reused": bad}, needs))
        for tier, draft in (("full", False), ("pr", True)):
            with self.assertRaises(ValueError):
                v.select([], tier, draft=draft, draft_reuse=record)
        self.assertIn("only a ready pull request run can reuse its draft run's results",
                      v.gate({**plan, "tier": "full"}, needs))
        self.assertIn("a lane reused from the draft run is still selected", v.gate({**plan, "windows": True}, needs))
        macos = {**record, "lanes": ["macos-host"]}
        routed = v.select(["crates/iptv-core/src/pr.rs"], draft_reuse=macos)
        self.assertEqual(routed["macos_host"], "skip")
        self.assertIn("macOS host checks reused from the draft run are still routed",
                      v.gate({**routed, "macos_host": "host"}, Aggregate.successful_needs({**routed, "macos_host": "host"})))
        # A unit the plan does not need is not recorded as reused.
        self.assertNotIn("draft_reused", v.select(["docs/ci.md"], draft_reuse=record))


class EmbeddedMarkdownScanner(unittest.TestCase):
    def test_literal_raw_and_deleted_markdown_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source.rs"
            source.write_text('include_str ! ("deleted.md"); include_bytes! {r#"bytes.MD"#}; include_str!["square.md"]; include_str!("other.sql");')
            self.assertEqual(list(markdown_includes(source)), [(Path(directory) / name).resolve()
                                                              for name in ("deleted.md", "bytes.MD", "square.md")])

    def test_comments_are_rust_trivia_and_commented_macros_are_ignored(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source.rs"
            source.write_text("let quote = '\"'; "
                              'include_str /* nested /* comment */ end */ ! ("help.md"); '
                              'include_bytes! /* comment */ ["bytes.md"]; '
                              'include_str! // comment\n {"line.md"}; '
                              '// include_str!("ignored.md");\n'
                              '/* include_str!("also-ignored.md"); */')
            self.assertEqual([path.name for path in markdown_includes(source)], ["help.md", "bytes.md", "line.md"])

    def test_unknown_computed_paths_fail_instead_of_hiding_consumers(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source.rs"
            for expression in ('include_str!(DOC)', 'include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/help.md"))'):
                source.write_text(expression)
                with self.assertRaisesRegex(AssertionError, "computed include path needs scanner support"):
                    list(markdown_includes(source))


class Selection(unittest.TestCase):
    def test_docs_do_not_start_builds(self):
        plan = v.select(["README.md", "docs/architecture.md", "AGENTS.md"])
        self.assertFalse(any(plan[lane] for lane in v.LANES))

    def test_consumed_docs_select_their_actual_consumers(self):
        self.assertTrue(v.select(["docs/platform-support.md"])["host"])
        self.assertTrue(v.select(["docs/development.md"])["helpers_full"])
        self.assertFalse(v.select(["docs/development.md"])["host"])
        self.assertFalse(v.select(["docs/release.md"])["helpers_full"])

    def test_changed_lint_wrappers_execute_as_well_as_receive_syntax_checks(self):
        for path in ("tools/ci/lint.sh", "tools/ci/check-line-length.sh"):
            self.assertTrue(v.select([path])["host"], path)
            self.assertTrue(v.select([path])["helpers_full"], path)

    def test_platform_and_production_key_inputs_have_required_lanes(self):
        for path in ("crates/iptv-app/src/host/native/credential_key.rs", "crates/iptv-app/src/host/native/credential_key/linux.rs",
                     "crates/iptv-app/src/wiring/runtime_owner.rs",
                     "crates/iptv-app/src/host/native.rs",
                     "crates/iptv-app/src/host/native/casting.rs",
                     "crates/iptv-app/src/host/native/casting/airplay.rs",
                     "tools/ci/isolated-credentials.py", "crates/iptv-store-sqlite/src/lib.rs"):
            self.assertTrue(v.select([path])["credentials"], path)
        for path in ("tools/fetch-mpvkit.sh", "tools/mpv-runtime-ios/runtime-ios.json",
                     "crates/iptv-player-mpv/src/mpv/ios.rs", "tools/ci/check-ios.sh",
                     "crates/iptv-app/nsh.json", "tools/check-ios-simulator-entitlements.sh",
                     "crates/iptv-app/src/host/native/apple_airplay.m", "tools/apple-airplay-probe/view.rs"):
            self.assertTrue(v.select([path])["ios"], path)
        self.assertFalse(v.select(["docs/architecture.md"])["ios"])

    def test_markdown_and_repository_metadata_use_light_checks(self):
        docs = ("hosts/tizen/README.md", "hosts/tizen-nsh/README.md", "crates/iptv-tui/README.md",
                "art/icon/README.md", "tools/README.md", "hosts/android/README.md", "crates/iptv-core/README.md",
                "docs/privacy-policy/index.html", "docs/screenshots/synthetic.png", "nested/NOTES.MD")
        metadata = (".github/pull_request_template.md", ".github/ISSUE_TEMPLATE/bug.yml",
                    ".github/ISSUE_TEMPLATE/config.yml", ".github/CODEOWNERS", ".github/dependabot.yml")
        for path in (*docs, *metadata):
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertFalse(any(plan[lane] for lane in v.LANES), plan)
                self.assertEqual(plan["macos_host"], "skip")
                self.assertEqual(plan["helpers_full"], path in metadata)
                self.assertFalse(plan["actionlint"])

    def test_packaged_markdown_and_unknown_inputs_keep_consumers(self):
        for path in ("tools/mpv-runtime/README.md", "tools/mpv-runtime-unix/build/README.md",
                     "crates/iptv-app/fonts/README.md", "LICENSE", "about.toml"):
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertTrue(plan["packages"])
                self.assertEqual(plan["windows-package"], not path.startswith("tools/mpv-runtime-unix/"))
                self.assertTrue(plan["android"])
        self.assertTrue(v.select(["tools/mpv-runtime-ios/README.md"])["ios"])
        for path in ("vendor/nsh-tv/README.md", "vendor/synthetic/README.md", ".gitattributes", "unknown.input"):
            self.assertTrue(v.select([path])["host"], path)
        # The explicit embedded-doc exception survives removal of the asset.
        self.assertTrue(v.select(["docs/platform-support.md"])["host"])

    def test_unrelated_workflows_select_helpers_and_actionlint_only(self):
        for name in ("prune-caches", "privacy-policy", "nsh-cli-releases", "release", "promote-native",
                     "mpv-runtime", "dependency-candidate", "new-standalone"):
            path = f".github/workflows/{name}.yml"
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertFalse(any(plan[lane] for lane in v.LANES), plan)
                self.assertTrue(plan["helpers_full"])
                self.assertTrue(plan["actionlint"])
        # Light inputs cannot suppress selection from unrelated production edits.
        mixed = v.select([".github/workflows/prune-caches.yml", "crates/iptv-core/src/guide.rs"])
        self.assertTrue(mixed["host"])
        self.assertTrue(mixed["fuzz"])
        self.assertTrue(mixed["stress"])

    def test_workflow_graph_is_transitive_and_unknown_forms_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workflows = root / ".github/workflows"
            workflows.mkdir(parents=True)
            (root / "fuzz").mkdir()
            (root / "fuzz/Cargo.toml").write_text((v.ROOT / "fuzz/Cargo.toml").read_text())
            (workflows / "validation.yml").write_text("jobs:\n  first:\n    uses: './.github/workflows/shared.yml' # comment\n")
            (workflows / "shared.yml").write_text('jobs:\n  second:\n    uses: "./.github/workflows/child.yaml"\n')
            (workflows / "child.yaml").write_text("jobs:\n  cycle:\n    uses: ./.github/workflows/shared.yml\n")
            self.assertEqual(v.validation_workflows(root), {f".github/workflows/{name}" for name in
                                                           ("validation.yml", "shared.yml", "child.yaml")})
            plan = v.select([".github/workflows/child.yaml"], root=root)
            self.assertEqual([lane for lane in v.LANES if not plan[lane]], ["coverage"])
            # Even a formerly classified lane becomes light when it is no longer called.
            self.assertFalse(any(v.select([".github/workflows/ci.yml"], root=root)[lane] for lane in v.LANES))
            for text in ("jobs:\n  x:\n    uses: ./.github/workflows/missing.yml\n",
                         'jobs: {x: {uses: "./.github/workflows/shared.yml"}}\n',
                         "jobs:\n  x:\n    uses: ${{ inputs.workflow }}\n",
                         'jobs:\n  x:\n    uses: "./.github\\u002fworkflows/ci.yml"\n',
                         "jobs:\n  x:\n    uses: *workflow-alias\n",
                         'jobs:\n  x:\n    "uses": "./.github\\u002fworkflows/ci.yml"\n',
                         'jobs:\n  x:\n    "us\\u0065s": "./.github\\u002fworkflows/ci.yml"\n',
                         'jobs: {x: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}}\n',
                         '{jobs: {x: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}}}\n',
                         'jobs:\n  x:\n    <<: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\n',
                         'jobs:\n  x: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\n',
                         'jobs:\n  x:\n    ?\n      uses\n    :\n      "./.github/\\\n      workflows/ci.yml"\n',
                         'jobs:\n  x:\n    {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\n',
                         'jobs:\n   x: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\n',
                         'jobs:\n    x: {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\n',
                         'env: &a {"us\\u0065s": "./.github\\u002fworkflows/ci.yml"}\njobs:\n  j:\n    *a\n',
                         'jobs:\n  x:\n      uses: "./.github\\u002fworkflows/ci.yml"\n'):
                (workflows / "validation.yml").write_text(text)
                self.assertIsNone(v.validation_workflows(root))
                plan = v.select([".github/workflows/unrelated.yml"], root=root)
                self.assertEqual([lane for lane in v.LANES if not plan[lane]], ["coverage"])

    def test_workflow_lint_is_selected_for_actions_and_full_tiers(self):
        self.assertTrue(v.select([".github/actions/setup/action.yml"])["actionlint"])
        self.assertTrue(v.select([], "full")["actionlint"])
        self.assertTrue(v.select([], "release")["actionlint"])
        self.assertFalse(v.select(["tools/ci/test-validation-plan.py"])["actionlint"])

    def assert_embedded_markdown_classified(self, root):
        found = set()
        for tree in ("crates", "hosts", "fuzz", "vendor"):
            for source in (root / tree).rglob("*.rs"):
                for included in markdown_includes(source):
                    path = included.relative_to(root).as_posix()
                    found.add(path)
                    self.assertFalse(v.documentation(path), f"{source}: embedded {path} needs a planner exception")
                    self.assertTrue(v.select([path])["host"], path)
        return found

    def test_rust_embedded_markdown_never_routes_as_documentation(self):
        self.assertIn("docs/platform-support.md", self.assert_embedded_markdown_classified(v.ROOT))

    def test_fuzz_and_vendor_markdown_consumers_cannot_bypass_the_guard(self):
        for tree in ("fuzz", "vendor"):
            with self.subTest(tree=tree), tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                source = root / tree / "src/synthetic.rs"
                source.parent.mkdir(parents=True)
                source.write_text('include_str!("../../docs/synthetic.md");')
                with self.assertRaisesRegex(AssertionError, "embedded docs/synthetic.md needs a planner exception"):
                    self.assert_embedded_markdown_classified(root)

    def test_packaging_helper_dependency_closure(self):
        for path in ("tools/ci/notices.hbs", "tools/ci/component-inventory.py", "tools/ci/crypto-native-notices.py",
                     "tools/ci/check-package-lock.py", "crates/iptv-cast/NOTICE-pyatv.md"):
            plan = v.select([path])
            self.assertTrue(plan["packages"], path)
            self.assertFalse(plan["android_package"], path)
            self.assertTrue(plan["windows-package"], path)
        plan = v.select(["tools/ci/verify-macos-dmg.py"])
        self.assertEqual([entry["platform"] for entry in plan["package_matrix"]["include"]], ["macos"])

    def test_pure_core_keeps_correctness_production_and_android_compile(self):
        plan = v.select(["crates/iptv-core/src/guide.rs"])
        for lane in ("host", "windows", "android"):
            self.assertTrue(plan[lane], lane)
        for lane in ("android_package", "packages", "windows-package", "smoke"):
            self.assertFalse(plan[lane], lane)
        self.assertTrue(plan["fuzz"])
        self.assertTrue(plan["stress"])

    def test_macos_host_uses_packaging_only_in_the_full_tier_when_both_are_selected(self):
        cases = (
            (["Cargo.lock"], "pr", "host"),
            # A PR runs both on parallel runners: the serial job ended last (#334).
            (["hosts/macos/Synthetic.swift"], "pr", "host"),
            ([".github/actions/setup/action.yml"], "pr", "host"),
            (["crates/iptv-core/src/guide.rs"], "pr", "host"),
            (["hosts/android/app/build.gradle.kts"], "pr", "skip"),
            (["hosts/ios/Synthetic.swift"], "pr", "skip"),
            (["tools/ci/smoke-macos-dmg.sh"], "pr", "skip"),
            ([], "full", "packages"),
            ([], "release", "host"),
        )
        for paths, tier, job in cases:
            with self.subTest(paths=paths, tier=tier):
                self.assertEqual(v.select(paths, tier)["macos_host"], job)
        self.assertFalse(v.select(["hosts/ios/Synthetic.swift"])["ios_on_host"])
        self.assertTrue(v.select(["Cargo.lock"])["ios_on_host"])
        # The macOS package still builds, and the host job carries the app harness and iOS.
        plan = v.select(["Cargo.lock", "tools/package-macos.sh"])
        self.assertIn({"platform": "macos", "os": "macos-15"}, plan["package_matrix"]["include"])
        self.assertTrue(plan["host"] and plan["macos_app"] and plan["ios_on_host"])
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(v.gate(plan, needs), [])
        self.assertIn("macOS host routing is missing or invalid", v.gate({**plan, "macos_host": "packages"}, needs))

    def test_pr_tier_skips_coverage_even_when_coverage_infrastructure_changes(self):
        for path in ("crates/iptv-app/src/screens/recordings_view.rs", "crates/iptv-app/tests/app/recordings.rs",
                     ".github/workflows/coverage.yml", ".github/actions/setup/action.yml",
                     "tools/ci/coverage.sh", "tools/ci/check-coverage-floors.py", "tools/ci/check-plan.py"):
            for draft in (False, True):
                with self.subTest(path=path, draft=draft):
                    plan = v.select([path], draft=draft)
                    self.assertFalse(plan["coverage"])
                    self.assertNotIn("coverage", plan["deferred"])

    def test_ci_helper_change_does_not_build_installers(self):
        plan = v.select(["tools/ci/test-sbom.py"])
        self.assertFalse(plan["host"])
        self.assertTrue(plan["helpers_full"])
        for lane in ("packages", "windows-package", "android_package", "coverage", "smoke"):
            self.assertFalse(plan[lane], lane)

    def test_graph_changes_validate_every_pr_lane(self):
        for path in (".github/workflows/validation.yml", ".github/actions/setup/action.yml", "tools/ci/apt-install.sh",
                     "tools/ci/native-candidates.json", "tools/ci/native_candidates.py", "tools/ci/run-xvfb.py"):
            plan = v.select([path])
            self.assertEqual([lane for lane in v.LANES if not plan[lane]], ["coverage"], path)

    def test_dependency_changes_keep_native_builds_without_desktop_installers(self):
        for path in ("Cargo.lock", "Cargo.toml", "crates/iptv-guide/Cargo.toml", "rust-toolchain.toml",
                     ".cargo/config.toml", "vendor/nsh-tv/src/lib.rs"):
            plan = v.select([path])
            for lane in ("host", "windows", "android", "smoke", "stress"):
                self.assertTrue(plan[lane], (path, lane))
            self.assertEqual(plan["fuzz"], v.fuzz_targets([], True))
            for lane in ("packages", "windows-package", "coverage"):
                self.assertFalse(plan[lane], (path, lane))
            self.assertEqual(plan["package_matrix"]["include"], [], path)

    def test_synchronized_dependency_locks_do_not_select_desktop_installers(self):
        plan = v.select(["Cargo.lock", "tools/ci/package.Cargo.lock", "fuzz/Cargo.lock", "hosts/tizen-nsh/Cargo.lock"])
        for lane in ("host", "windows", "android", "helpers_full"):
            self.assertTrue(plan[lane], lane)
        self.assertFalse(plan["packages"])
        self.assertFalse(plan["windows-package"])
        package_lock_only = v.select(["tools/ci/package.Cargo.lock"])
        self.assertTrue(package_lock_only["android"])
        self.assertTrue(package_lock_only["smoke"])
        self.assertTrue(package_lock_only["helpers_full"])

    def test_native_and_ui_changes_keep_both_form_factors(self):
        for path in ("crates/iptv-app/src/playback/video.rs", "crates/iptv-runtime/src/lib.rs", "hosts/android/app/src/main/Synthetic.kt",
                     "crates/iptv-player-mpv/src/player.rs", "crates/iptv-nav/src/lib.rs"):
            self.assertTrue(v.select([path])["smoke"], path)

    def test_presentation_changes_run_android_smoke_but_domain_core_does_not(self):
        for path in ("crates/iptv-presentation/src/guide.rs",
                     "crates/iptv-presentation/src/i18n.rs",
                     "crates/iptv-presentation/src/i18n/messages.tsv"):
            self.assertTrue(v.select([path])["smoke"], path)
        self.assertFalse(v.select(["crates/iptv-core/src/recording.rs"])["smoke"])

    def test_app_harness_changes_need_host_tests_but_no_android_or_ios_build(self):
        paths = ["crates/iptv-app/tests/app/play_bar.rs", "crates/iptv-app/tests/app/fixtures/playlist.m3u"]
        plan = v.select(paths)
        self.assertTrue(plan["host"])
        self.assertTrue(plan["windows"])
        self.assertFalse(any(plan[lane] for lane in ("android", "ios", "smoke", "packages", "windows-package")))
        self.assertTrue(v.select([*paths, "crates/iptv-app/src/playback/play_bar.rs"])["smoke"])

    def test_leaf_workflow_edits_exercise_their_lane(self):
        for path, selected in v.LANE_WORKFLOWS.items():
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertEqual([lane for lane in v.LANES if plan[lane]], [] if selected == "coverage" else [selected])
                self.assertTrue(plan["helpers_full"])

    def test_storage_and_epg_changes_keep_large_regressions(self):
        for path in ("crates/iptv-store-sqlite/src/lib.rs", "crates/iptv-import/src/lib.rs", "crates/iptv-epg/src/lib.rs",
                     "crates/iptv-providers/src/xtream/parse.rs", "crates/iptv-guide/src/combined.rs",
                     "crates/iptv-core/src/lib.rs", "crates/iptv-library/src/lib.rs",
                     "crates/iptv-settings/src/lib.rs", "crates/iptv-sqlcipher-init/src/lib.rs"):
            self.assertTrue(v.select([path])["stress"], path)

    def test_execution_wrappers_exercise_their_lanes(self):
        self.assertTrue(v.select(["tools/ci/run-xvfb.py"])["host"])
        self.assertEqual(v.select(["tools/ci/run-fuzz.py"])["fuzz"], v.fuzz_targets([], True))

    def test_linux_smoke_images_select_only_linux_packaging(self):
        images = list((v.ROOT / "tools/ci").glob("Dockerfile.*-smoke"))
        self.assertTrue(images)
        for image in images:
            path = image.relative_to(v.ROOT).as_posix()
            self.assertEqual([entry["platform"] for entry in v.select([path])["package_matrix"]["include"]], ["linux"], path)

    def test_parser_changes_select_related_targets(self):
        self.assertEqual(v.fuzz_targets(["crates/iptv-providers/src/m3u/parser.rs"]), ["catchup", "gzip", "m3u"])
        self.assertEqual(v.fuzz_targets(["crates/iptv-providers/src/xtream.rs"]), ["xtream"])
        self.assertEqual(v.fuzz_targets(["crates/iptv-net/src/playback/hls.rs"]), ["dash", "hls"])
        self.assertEqual(v.fuzz_targets(["fuzz/fuzz_targets/xmltv.rs"]), ["xmltv"])
        self.assertEqual(v.fuzz_targets(["fuzz/shared.rs"]), v.fuzz_targets([], True))

    def test_all_full_tiers_explicitly_select_every_lane(self):
        for tier in ("full", "release"):
            plan = v.select([], tier)
            delegated = ("android", "packages", "windows-package") if tier == "release" else ()
            self.assertTrue(all(plan[lane] for lane in v.LANES if lane not in delegated))
            self.assertFalse(plan["android_package"])
            for lane in delegated:
                self.assertFalse(plan[lane])
            self.assertEqual(plan["tier"], tier)
        with self.assertRaises(ValueError):
            v.select([], "typo")

    def test_platform_packaging_scripts_are_selected(self):
        for path in ("tools/ci/native-sources.py", "tools/ci/package-linux.sh", "tools/package-macos.sh"):
            self.assertTrue(v.select([path])["packages"], path)
        self.assertTrue(v.select(["tools/package-windows.ps1"])["windows-package"])
        self.assertTrue(v.select(["hosts/android/app/build.gradle.kts"])["android"])

    def test_linux_icon_selects_linux_packaging(self):
        plan = v.select(["crates/iptv-app/icon-linux.png"])
        self.assertEqual([entry["platform"] for entry in plan["package_matrix"]["include"]], ["linux"])

    def test_nsh_packager_revision_selects_its_desktop_consumers(self):
        plan = v.select(["nsh.rev"])
        self.assertEqual([entry["platform"] for entry in plan["package_matrix"]["include"]], ["linux", "macos"])
        self.assertFalse(plan["windows-package"])
        self.assertTrue(plan["windows"])

    def test_mobile_packaging_scripts_do_not_select_desktop_installers(self):
        for path in ("tools/ci/package-android.sh", "tools/ci/package-ios.sh"):
            plan = v.select([path])
            self.assertFalse(plan["packages"], path)
            self.assertFalse(plan["windows-package"], path)

    def test_version_stamping_changes_exercise_all_package_consumers(self):
        plan = v.select(["tools/ci/version.py"])
        self.assertTrue(plan["windows-package"])
        self.assertTrue(plan["packages"])
        self.assertEqual([entry["platform"] for entry in plan["package_matrix"]["include"]], ["linux", "macos"])

    def test_windows_resource_changes_exercise_compilation_and_installer(self):
        for path in ("crates/iptv-app/windows.rc", "crates/iptv-app/icon.ico"):
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertTrue(plan["windows"])
                self.assertTrue(plan["windows-package"])

    def test_installer_definition_and_compiler_setup_exercise_windows_packaging(self):
        for path in ("tools/ci/windows-installer.iss", "tools/ci/setup-inno.ps1"):
            with self.subTest(path=path):
                plan = v.select([path])
                self.assertTrue(plan["windows-package"])
                self.assertFalse(plan["packages"])
                self.assertFalse(plan["android_package"])
    def test_platform_specific_package_changes_do_not_build_the_other_installer(self):
        for path, platform in (("tools/ci/package-linux.sh", "linux"), ("tools/package-macos.sh", "macos")):
            plan = v.select(["Cargo.lock", path])
            self.assertEqual([entry["platform"] for entry in plan["package_matrix"]["include"]], [platform])
            self.assertFalse(plan["windows-package"], path)
        plan = v.select(["Cargo.lock", "tools/package-windows.ps1"])
        self.assertTrue(plan["windows-package"])
        self.assertFalse(plan["packages"])



class Aggregate(unittest.TestCase):
    def setUp(self):
        self.plan = v.select(["crates/iptv-core/src/guide.rs"])
        self.needs = self.successful_needs(self.plan)

    @staticmethod
    def successful_needs(plan):
        needs = {lane: {"result": "success" if plan[lane] else "skipped"} for lane in v.LANES}
        needs.update(plan={"result": "success"}, helpers={"result": "success"},
                     candidate={"result": "success" if plan["candidate_build"] else "skipped"})
        macos_host = plan["macos_host"]
        if macos_host != "skip":
            needs[macos_host].setdefault("outputs", {})["macos-host-verified"] = "true"
            if plan["macos_app"]:
                needs[macos_host]["outputs"][v.MACOS_APP_VERIFIED] = "true"
        for lane, evidence in v.HOST_VERIFICATIONS.items():
            if plan[f"{lane}_on_host"]:
                needs[lane]["result"] = "skipped"
                job = macos_host if lane == "ios" else "host"
                needs[job].setdefault("outputs", {})[evidence] = "true"
        return needs

    def test_shipping_candidate_builds_are_part_of_the_same_aggregate(self):
        self.plan = v.select([], 'release', candidate_build=True)
        self.needs = self.successful_needs(self.plan)
        self.assertEqual(v.gate(self.plan, self.needs), [])
        for result in ('failure', 'skipped', 'cancelled', None):
            self.needs['candidate']['result'] = result
            self.assertTrue(v.gate(self.plan, self.needs), result)
        for tier in ('pr', 'full'):
            with self.assertRaises(ValueError):
                v.select([], tier, candidate_build=True)

    def test_successful_selection_and_deliberate_skips_pass(self):
        self.assertEqual(v.gate(self.plan, self.needs), [])

    def test_a_draft_defers_heavy_lanes_and_never_passes_the_gate(self):
        # A shared CI input selects the heavy PR lanes.
        ready = v.select([".github/actions/setup/action.yml"])
        draft = v.select([".github/actions/setup/action.yml"], draft=True)
        self.assertFalse(ready["draft"])
        self.assertEqual(ready["deferred"], [])
        self.assertEqual(draft["deferred"], [*v.DRAFT_DEFERRED, "macos_host", "ios", "fuzz"])
        for lane in v.DRAFT_DEFERRED:
            self.assertTrue(ready[lane], lane)
            self.assertFalse(draft[lane], lane)
        self.assertEqual(draft["package_matrix"], {"include": []})
        for lane in ("host", "android", "credentials", "stress"):
            self.assertEqual(draft[lane], ready[lane], lane)
        # The Windows test lanes (core and app) wait for the ready run (decision 21).
        self.assertTrue(ready["windows"])
        self.assertFalse(draft["windows"])
        self.assertEqual(ready["macos_host"], "host")
        self.assertEqual(draft["macos_host"], "skip")
        self.assertTrue(ready["ios_on_host"])
        self.assertFalse(draft["ios"] or draft["ios_on_host"])
        self.assertTrue(ready["fuzz"])
        self.assertEqual(draft["fuzz"], [])
        # Every selected lane passing still fails a draft, naming what it deferred, so a
        # draft's result can never satisfy required checks on the commit once it is ready.
        errors = v.gate(draft, self.successful_needs(draft))
        self.assertEqual(len(errors), 1)
        self.assertIn("Validation deferred for draft pull request", errors[0])
        self.assertIn("windows, packages, windows-package, smoke", errors[0])
        self.assertEqual(v.gate(ready, self.successful_needs(ready)), [])
        # A failing lane is still reported beside the draft notice.
        needs = self.successful_needs(draft)
        needs["host"]["result"] = "failure"
        self.assertIn("selected host: failure", v.gate(draft, needs))
        self.assertEqual(v.select(["docs/ci.md"], draft=True)["deferred"], [])

    def test_a_draft_no_longer_runs_windows_and_the_ready_run_selects_it_as_before(self):
        for paths in ([".github/actions/setup/action.yml"], ["crates/iptv-app/src/lib.rs"]):
            draft = v.select(paths, draft=True)
            ready = v.select(paths)
            self.assertFalse(draft["windows"], paths)
            self.assertIn("windows", draft["deferred"], paths)
            self.assertTrue(ready["windows"], paths)
            self.assertNotIn("windows", ready["deferred"], paths)
        # A draft that selects no Windows lane has nothing of it to defer; docs stay unselected either way.
        self.assertFalse(v.select(["docs/ci.md"], draft=True)["windows"])
        self.assertNotIn("windows", v.select(["docs/ci.md"], draft=True)["deferred"])
        # Master and merge candidates are unchanged: only a draft pull request run defers lanes.
        self.assertTrue(v.select([".github/actions/setup/action.yml"], tier="full")["windows"])
        # A draft run that did not run Windows leaves the ready run to select it.
        record = {"run_id": 960, "attempt": 1, "head_sha": "a" * 40, "lanes": ["host-linux", "android"]}
        plan = v.select([".github/actions/setup/action.yml"], draft_reuse=record)
        self.assertTrue(plan["windows"])

    def test_gate_marks_only_a_clean_draft_and_still_fails(self):
        draft = v.select(["tools/ci/validation-plan.py"], draft=True)
        needs = self.successful_needs(draft)
        for result in ("success", "failure"):
            needs["helpers"]["result"] = result
            with tempfile.TemporaryDirectory() as temp:
                output = Path(temp) / "output"
                output.touch()
                env = {"PLAN": v.json.dumps(draft), "NEEDS": v.json.dumps(needs), "GITHUB_OUTPUT": str(output)}
                with mock.patch.dict(os.environ, env, clear=True), mock.patch("sys.argv", ["plan", "gate"]):
                    with redirect_stderr(io.StringIO()):
                        self.assertTrue(v.main())
                self.assertEqual(output.read_text(), "draft_only=true\n" if result == "success" else "")

    def test_drafts_keep_reusable_mac_and_explicit_ios_checks(self):
        core = v.select(["crates/iptv-core/src/guide.rs"], draft=True)
        self.assertEqual(core["macos_host"], "host")
        self.assertTrue(core["ios_on_host"])
        paths = ["crates/iptv-app/src/shell/desktop.rs", ".github/workflows/ios.yml"]
        direct = v.select(paths, draft=True)
        self.assertEqual(direct["macos_host"], "skip")
        self.assertTrue(direct["ios"])
        self.assertFalse(direct["ios_on_host"])
        self.assertNotIn("ios", direct["deferred"])

    def test_deferral_switch_restores_draft_jobs_without_changing_ready(self):
        paths = [".github/actions/setup/action.yml"]
        draft = v.select(paths, draft=True, defer_repeated=False)
        self.assertEqual(draft["deferred"], list(v.DRAFT_DEFERRED))
        self.assertEqual(draft["macos_host"], "host")
        self.assertTrue(draft["ios_on_host"])
        self.assertEqual(draft["fuzz"], v.select(paths)["fuzz"])
        self.assertEqual(v.select(paths), v.select(paths, defer_repeated=False))

    def test_draft_selection_is_validated(self):
        for tier in ("full", "release"):
            with self.assertRaises(ValueError):
                v.select([], tier, draft=True)

    def test_advisory_lanes_warn_without_blocking_but_fail_closed_when_missing_or_skipped(self):
        for tier in ("full", "release"):
            plan = v.select([], tier)
            for lane in v.ADVISORY_LANES:
                self.assertTrue(bool(plan[lane]), f"{tier}:{lane}")
                for result in ("failure", "cancelled"):
                    needs = self.successful_needs(plan)
                    needs[lane]["result"] = result
                    self.assertEqual(v.gate(plan, needs), [], f"{tier}:{lane} {result} should be advisory")
                    self.assertEqual(
                        v.advisory_warnings(plan, needs),
                        [f"advisory {lane}: {result} (non-blocking)"],
                    )
                for bad in ("skipped", ""):
                    needs = self.successful_needs(plan)
                    needs[lane]["result"] = bad
                    self.assertTrue(v.gate(plan, needs), f"{tier}:{lane} {bad!r} must still fail closed")
        # PR tier also treats selected advisory lanes (e.g. fuzz, stress) as non-blocking.
        ready = v.select([".github/actions/setup/action.yml"])
        for lane in ("fuzz", "stress"):
            self.assertTrue(bool(ready[lane]), lane)
            needs = self.successful_needs(ready)
            needs[lane]["result"] = "failure"
            self.assertEqual(v.gate(ready, needs), [])
            self.assertEqual(v.advisory_warnings(ready, needs), [f"advisory {lane}: failure (non-blocking)"])
        # Core blocking lanes still fail the gate.
        needs = self.successful_needs(ready)
        needs["host"]["result"] = "failure"
        self.assertIn("selected host: failure", v.gate(ready, needs))
        # main() exits 0 and records the advisory warning in GITHUB_STEP_SUMMARY.
        release = v.select([], "release")
        needs = self.successful_needs(release)
        needs["coverage"]["result"] = "failure"
        with tempfile.TemporaryDirectory() as temp:
            summary = Path(temp) / "summary.md"
            env = {
                "PLAN": v.json.dumps(release),
                "NEEDS": v.json.dumps(needs),
                "GITHUB_STEP_SUMMARY": str(summary),
            }
            with mock.patch.dict(os.environ, env, clear=True), mock.patch("sys.argv", ["plan", "gate"]):
                with redirect_stderr(io.StringIO()):
                    self.assertFalse(v.main())
            self.assertIn("advisory coverage: failure (non-blocking)", summary.read_text())
        with self.assertRaises(ValueError):
            v.select([], draft="true")
        for plan in ({**self.plan, "draft": "yes"}, {**self.plan, "deferred": ["host"]},
                     {**self.plan, "deferred": ["smoke"]}):
            self.assertIn("draft selection is missing or invalid", v.gate(plan, self.needs))
        self.assertEqual(v.gate({k: x for k, x in self.plan.items() if k not in ("draft", "deferred")}, self.needs), [])

    def test_ready_prs_reaching_macos_app_paths_run_the_macos_app_harness(self):
        # #466 merged a macOS-only failure: the PR's macOS job ran only the player tests.
        for path in ("crates/iptv-app/src/shell/desktop.rs", "crates/iptv-app/tests/app/desktop_workflows.rs",
                     "crates/iptv-player-mpv/src/lib.rs", "crates/iptv-cast/src/lib.rs",
                     "crates/iptv-runtime/src/lib.rs", "nsh.rev", "Cargo.lock", "vendor/nsh-tv/src/lib.rs",
                     ".github/workflows/ci.yml", ".github/workflows/validation.yml", "tools/ci/check-plan.py"):
            with self.subTest(path=path):
                ready = v.select([path])
                self.assertTrue(ready["macos_app"])
                self.assertIn(ready["macos_host"], ("host", "packages"))
                needs = self.successful_needs(ready)
                self.assertEqual(v.gate(ready, needs), [])
                needs[ready["macos_host"]]["outputs"].pop(v.MACOS_APP_VERIFIED)
                self.assertIn("selected macOS application harness did not report success", v.gate(ready, needs))
                draft = v.select([path], draft=True)
                self.assertFalse(draft["macos_app"])
                self.assertIn("macos_app", draft["deferred"])
                self.assertEqual(draft["macos_host"], "skip")
                self.assertIn("macos_host", draft["deferred"])
        # Documentation, portable crates and other hosts keep today's macOS work.
        for path in ("docs/ci.md", "README.md", "crates/iptv-core/src/guide.rs", "hosts/android/build.gradle.kts",
                     "crates/iptv-presentation/src/lib.rs"):
            with self.subTest(path=path):
                self.assertFalse(v.select([path])["macos_app"])
        # Full tiers already run the whole macOS suite; the selection is a PR refinement.
        for tier, options in (("full", {}), ("release", {"candidate_build": True})):
            plan = v.select([], tier, **options)
            self.assertFalse(plan["macos_app"])
            self.assertEqual(v.gate(plan, self.successful_needs(plan)), [])
            self.assertIn("macOS application harness selection is missing or invalid",
                          v.gate({**plan, "macos_app": True}, self.successful_needs(plan)))
        self.assertIn("macOS application harness selection is missing or invalid",
                      v.gate({**self.plan, "macos_app": "true"}, self.needs))
        docs = v.select(["docs/ci.md"])
        self.assertIn("macOS application harness selection is missing or invalid",
                      v.gate({**docs, "macos_app": True}, self.successful_needs(docs)))

    def test_mac_and_ios_evidence_must_come_from_the_selected_runner(self):
        # The full tier collocates them on the package runner; a PR on the host runner.
        for plan, selected, other in ((v.select([], "full"), "packages", "host"),
                                      (v.select(["Cargo.lock", "tools/package-macos.sh"]), "host", "packages")):
            with self.subTest(tier=plan["tier"]):
                self.assertEqual(plan["macos_host"], selected)
                self.assertTrue(plan["ios_on_host"])
                needs = self.successful_needs(plan)
                self.assertEqual(v.gate(plan, needs), [])
                needs[other].setdefault("outputs", {}).update(needs[selected].pop("outputs"))
                self.assertIn("macOS host checks did not report success", v.gate(plan, needs))
                self.assertIn("selected ios: missing successful host verification", v.gate(plan, needs))

    def test_dependency_pr_requires_native_evidence_with_both_installers_skipped(self):
        plan = v.select(["Cargo.toml", "Cargo.lock"])
        needs = self.successful_needs(plan)
        self.assertEqual(needs["packages"]["result"], "skipped")
        self.assertEqual(needs["windows-package"]["result"], "skipped")
        self.assertEqual(v.gate(plan, needs), [])
        needs["host"]["outputs"].pop("macos-host-verified")
        self.assertIn("macOS host checks did not report success", v.gate(plan, needs))

    def test_host_and_standalone_routing(self):
        cases = (("credentials", "tools/ci/isolated-credentials.py", False),
                 ("credentials", "crates/iptv-store-sqlite/src/lib.rs", True),
                 ("ios", "tools/ci/check-ios.sh", False),
                 ("ios", "crates/iptv-core/src/guide.rs", True))
        for lane, path, on_host in cases:
            with self.subTest(lane=lane, path=path):
                plan = v.select([path])
                self.assertTrue(plan[lane])
                self.assertEqual(plan[f"{lane}_on_host"], on_host)
                needs = self.successful_needs(plan)
                self.assertEqual(v.gate(plan, needs), [])
                if on_host:
                    evidence = v.HOST_VERIFICATIONS[lane]
                    needs["host"]["outputs"].pop(evidence)
                    self.assertIn(f"selected {lane}: missing successful host verification", v.gate(plan, needs))
                    needs["host"]["outputs"][evidence] = "true"
                needs[lane]["result"] = "failure"
                self.assertTrue(v.gate(plan, needs))
                if not on_host:
                    plan[f"{lane}_on_host"] = True
                    self.assertIn(f"host routing is missing or invalid for {lane}", v.gate(plan, needs))

    def test_edits_to_standalone_workflows_exercise_their_own_setup_alongside_host_tests(self):
        for lane in ("credentials", "ios"):
            with self.subTest(lane=lane):
                paths = [f".github/workflows/{lane}.yml", "crates/iptv-core/src/guide.rs"]
                plan = v.select(paths)
                self.assertTrue(plan["host"])
                self.assertTrue(plan[lane])
                self.assertFalse(plan[f"{lane}_on_host"])
                needs = self.successful_needs(plan)
                self.assertEqual(v.gate(plan, needs), [])
                needs["host"].setdefault("outputs", {})[v.HOST_VERIFICATIONS[lane]] = "true"
                needs[lane]["result"] = "skipped"
                self.assertIn(f"selected {lane}: skipped", v.gate(plan, needs))
                self.assertEqual(
                    v.select(paths, "release", candidate_build=True),
                    v.select([], "release", candidate_build=True),
                )

    def test_android_compile_and_windows_failures_block_even_when_packages_skip(self):
        for lane in ("android", "windows"):
            self.needs[lane]["result"] = "failure"
            self.assertTrue(v.gate(self.plan, self.needs))
            self.needs[lane]["result"] = "success"

    def test_canceled_missing_or_unexpected_skipped_selected_job_fails(self):
        for result in ("cancelled", "failure", "skipped", None):
            self.needs["host"]["result"] = result
            self.assertTrue(v.gate(self.plan, self.needs))

    def test_missing_or_failed_classification_fails(self):
        for result in ("failure", "cancelled", "skipped", None):
            self.needs["plan"]["result"] = result
            self.assertTrue(v.gate(self.plan, self.needs))
        self.assertTrue(v.gate({}, self.needs))

    def test_missing_or_failed_helpers_fail(self):
        self.needs.pop("helpers")
        self.assertTrue(v.gate(self.plan, self.needs))

    def test_corrupted_plan_values_cannot_be_accepted_as_skips(self):
        for value in ("false", 0, None):
            self.plan["host"] = value
            self.assertTrue(v.gate(self.plan, self.needs))
        self.plan["host"] = True
        self.plan["fuzz"] = "[]"
        self.assertTrue(v.gate(self.plan, self.needs))

    def test_unexpected_failure_on_an_unselected_job_is_not_hidden(self):
        self.needs["coverage"]["result"] = "failure"
        self.assertTrue(v.gate(self.plan, self.needs))


RUST_ATTRIBUTES = r"((?:#\[[^\]]*\]\s*)*)"
# cfg(test) or cfg(all(..., test, ...)) with `test` a direct argument, never
# inside not(...): compiled only into test builds.
TEST_CFG = re.compile(r"#\[cfg\(\s*(?:test\s*\)|all\(\s*(?:[^()\]]*,\s*)*test\s*[,)])")


def module_declarations(source):
    """The attribute blocks of every module declared by this test-only file, across its crate."""
    crate = v.ROOT.joinpath(*source.relative_to(v.ROOT).parts[:2])
    stem, directory = source.stem, source.parent
    found = []
    for candidate in crate.rglob("*.rs"):
        text = candidate.read_text()
        for match in re.finditer(RUST_ATTRIBUTES + r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;", text):
            attributes, name = match[1], match[2]
            path = re.search(r'#\[path\s*=\s*"([^"]+)"\]', attributes)
            if path:
                if (candidate.parent / path[1]).resolve() == source.resolve():
                    found.append(attributes)
                continue
            if name != stem:
                continue
            if candidate in (directory.with_suffix(".rs"), directory / "mod.rs", directory / "lib.rs",
                             directory / "main.rs"):
                found.append(attributes)
            elif candidate in (directory.parent.with_suffix(".rs"), directory.parent / "mod.rs"):
                # Declared inside an inline `mod <directory> { ... }` of the grandparent.
                inline = [block[1] for block in re.finditer(RUST_ATTRIBUTES + rf"mod\s+{directory.name}\s*\{{",
                                                              text[:match.start()])]
                if inline:
                    found.append(inline[-1])
    return found


class TestOnlyChanges(unittest.TestCase):
    def test_test_only_paths(self):
        for path in ("crates/iptv-app/tests/app/vod_library.rs", "crates/iptv-app/tests/app/fixtures/playlist.m3u",
                     "crates/iptv-app/src/host/native/casting/tests.rs", "crates/iptv-runtime/src/imports/recovery_tests.rs",
                     "crates/iptv-store-sqlite/tests/it/migrations.rs"):
            self.assertTrue(v.test_only(path), path)
        # A `tests/` directory inside src can hold shared fixtures (iptv-cast's test-support feature).
        for path in ("crates/iptv-cast/src/googlecast/tests/fixture.rs", "crates/iptv-app/src/tests_support.rs",
                     "crates/iptv-app/build.rs", "tools/ci/test-sbom.py", "crates/iptv-app/src/lib.rs"):
            self.assertFalse(v.test_only(path), path)

    def test_test_configuration_pattern(self):
        for attribute in ("#[cfg(test)]", "#[cfg(all(test, feature = \"native\"))]",
                          "#[cfg(all(target_os = \"linux\", test))]", "#[cfg(all(test, not(target_family = \"wasm\")))]"):
            self.assertRegex(attribute, TEST_CFG)
        for attribute in ("#[cfg(not(test))]", "#[cfg(any(test, feature = \"test-support\"))]",
                          "#[cfg(all(feature = \"foo\", not(test)))]", "#[cfg(feature = \"test\")]",
                          "#[cfg(all(not(target_arch = \"wasm32\"), any(test, target_os = \"android\")))]"):
            self.assertNotRegex(attribute, TEST_CFG)

    def test_every_test_module_file_is_compiled_only_into_tests(self):
        tracked = subprocess.check_output(["git", "ls-files", "-z", "crates"], cwd=v.ROOT, text=True).split("\0")
        modules = [path for path in tracked if v.test_only(path) and not re.match(r"crates/[^/]+/tests/", path)]
        self.assertGreater(len(modules), 20)
        for path in modules:
            with self.subTest(path=path):
                declarations = module_declarations(v.ROOT / path)
                self.assertTrue(declarations, "no module declaration found; teach module_declarations its form")
                for attributes in declarations:
                    self.assertRegex(attributes, TEST_CFG, "declare test-only files under #[cfg(test)]")

    def test_production_code_never_includes_integration_test_files(self):
        tracked = subprocess.check_output(["git", "ls-files", "-z", "crates"], cwd=v.ROOT, text=True).split("\0")
        for path in tracked:
            if not path.endswith(".rs") or v.test_only(path) or path.split("/")[2] not in ("src", "build.rs"):
                continue
            text = (v.ROOT / path).read_text()
            if "tests/" not in text:
                continue
            declarations = module_declarations(v.ROOT / path)
            if declarations and all(TEST_CFG.search(attributes) for attributes in declarations):
                continue  # This whole module is compiled only into tests.
            # Modules under #[cfg(test)] may share integration-test support files.
            targets = re.findall(r'include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"', text)
            for declaration in re.finditer(RUST_ATTRIBUTES + r"(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*;", text):
                target = re.search(r'#\[path\s*=\s*"([^"]+)"\]', declaration[1])
                if target and not TEST_CFG.search(declaration[1]):
                    targets.append(target[1])
            for target in targets:
                resolved = (v.ROOT / path).parent.joinpath(target).resolve()
                if resolved.is_relative_to(v.ROOT):
                    relative = resolved.relative_to(v.ROOT).as_posix()
                    self.assertIsNone(re.match(r"crates/[^/]+/tests/", relative), (path, target))

    def test_test_only_changes_skip_targets_that_never_compile_tests(self):
        for paths in (["crates/iptv-app/tests/app/vod_library.rs"],
                      ["crates/iptv-providers/src/m3u/tests.rs"],
                      ["crates/iptv-runtime/src/imports/recovery_tests.rs", "crates/iptv-net/tests/it/hls.rs"]):
            with self.subTest(paths=paths):
                plan = v.select(paths)
                for lane in ("android", "smoke", "ios", "packages", "windows-package"):
                    self.assertFalse(plan[lane], lane)
                self.assertEqual(plan["fuzz"], [])
                self.assertTrue(plan["host"] and plan["windows"])
                self.assertNotEqual(plan["macos_host"], "skip")
                self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])
        # Storage tests still run the allocation and credential lanes that execute them.
        plan = v.select(["crates/iptv-store-sqlite/tests/it/migrations.rs"])
        self.assertTrue(plan["stress"] and plan["credentials"])
        # The same crate's production code keeps its usual lanes.
        plan = v.select(["crates/iptv-providers/src/m3u/parser.rs"])
        self.assertTrue(plan["android"])
        self.assertEqual(plan["fuzz"], ["catchup", "gzip", "m3u"])


class ScopedCiInputs(unittest.TestCase):
    def test_the_planner_alone_runs_only_helpers(self):
        plan = v.select(["tools/ci/validation-plan.py", "tools/ci/test-validation-plan.py", "docs/ci.md"])
        self.assertFalse(any(plan[lane] for lane in v.LANES))
        self.assertEqual((plan["macos_host"], plan["macos_app"], plan["helpers_full"]), ("skip", False, True))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_the_cargo_check_runner_runs_the_lanes_that_execute_it(self):
        plan = v.select(["tools/ci/check-plan.py", "tools/ci/test-check-plan.py"])
        self.assertEqual([lane for lane in v.LANES if plan[lane]], ["host", "windows"])
        self.assertEqual((plan["macos_host"], plan["macos_app"]), ("host", True))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_scoped_inputs_with_any_other_ci_input_select_every_pr_lane(self):
        for other in ("tools/ci/apt-install.sh", ".github/workflows/validation.yml", "tools/ci/pins.py"):
            for scoped in v.SCOPED_CI:
                with self.subTest(other=other, scoped=scoped):
                    plan = v.select([scoped, other])
                    self.assertEqual([lane for lane in v.LANES if not plan[lane]], ["coverage"])

    def test_scoped_inputs_are_ci_inputs_and_their_consumers_are_known(self):
        for path, lanes in v.SCOPED_CI.items():
            self.assertIn(path, v.CI)
            self.assertLessEqual(set(lanes), set(v.LANES))
        # Every workflow or script naming the cargo check runner belongs to a scoped lane,
        # the helpers (planner, candidates, the flaky ledger's log parser, whose tests the
        # helpers job runs for any change) or the runner's own entry points.
        users = subprocess.check_output(["git", "grep", "-l", "check-plan.py", "--", ".github", "tools", "hosts"],
                                        cwd=v.ROOT, text=True).split()
        expected = {".github/workflows/ci.yml", ".github/workflows/package-check.yml", ".github/workflows/windows.yml",
                    "tools/build-windows.ps1", "tools/check.sh", "tools/ci/coverage.sh", "tools/ci/dependency-candidate.py",
                    "tools/ci/release-candidate.py", "tools/ci/validation-plan.py", "tools/ci/flaky-ledger.py"}
        self.assertLessEqual({path for path in users if not re.search(r"(^|/)test[-_]", path)}, expected,
                             "a new consumer of check-plan.py: extend SCOPED_CI or drop the scope")


VERSION_REPOSITORY = {
    "experiments/meow-rs/Cargo.lock": 'version = 4\n\n[[package]]\nname = "a"\nversion = "0.1.4"\n',
    "Cargo.toml": '[workspace]\nmembers = ["crates/a"]\n\n[workspace.package]\nversion = "0.1.4"\nedition = "2024"\n\n'
                  '[workspace.dependencies]\nserde = { version = "1.0.1" }\n',
    "Cargo.lock": '# generated\nversion = 4\n\n[[package]]\nname = "a"\nversion = "0.1.4"\ndependencies = [\n "serde",\n]\n\n'
                  '[[package]]\nname = "serde"\nversion = "0.1.4"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n',
    "crates/iptv-app/nsh.json": '{\n  "app": {\n    "version": "0.1.4"\n  },\n  "version": "0.1.4",\n  "schemes": []\n}\n',
    "hosts/tizen-nsh/Cargo.toml": '[package]\nname = "patina-tizen"\nversion = "0.1.4"\n\n[dependencies]\nx = { version = "0.1.4" }\n',
    "CHANGELOG.md": "# Changelog\n",
    v.COVERAGE_FLOORS: "a = 90.0\n",
    "crates/a/src/lib.rs": "pub fn a() {}\n",
}


def bumped(text, old="0.1.4", new="0.1.5"):
    """What tools/bump-version.py writes: only the workspace's own version lines."""
    lines = text.split("\n")
    for index, line in enumerate(lines):
        if line in (f'version = "{old}"', f'  "version": "{old}",') and not (
                index and lines[index - 1] == 'name = "serde"'):
            lines[index] = line.replace(old, new)
    return "\n".join(lines)


class VersionBump(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = IncrementalRepository.__new__(IncrementalRepository)
        self.repo.root = Path(directory.name)
        self.repo.git("init", "-q", "-b", "master")
        self.base = self.repo.commit(VERSION_REPOSITORY, "base")

    def bump(self, **overrides):
        files = {path: bumped(text) for path, text in VERSION_REPOSITORY.items() if path != "crates/a/src/lib.rs"}
        files["CHANGELOG.md"] = "# Changelog\n\n## 0.1.5\n"
        files.update(overrides)
        return self.repo.commit(files, "bump")

    def test_a_bump_and_its_changelog_are_version_only(self):
        self.assertTrue(v.version_bump_only(self.base, self.bump(), self.repo.root))

    def test_a_bump_with_raised_coverage_floors_keeps_the_narrow_plan(self):
        for floors, narrow in (("a = 90.5\n", True), ("a = 89.9\n", False), ("a = 91.0\nb = 80.0\n", False)):
            with self.subTest(floors=floors):
                self.repo.git("reset", "-q", "--hard", self.base)
                head = self.bump(**{v.COVERAGE_FLOORS: floors})
                version_only = v.version_bump_only(self.base, head, self.repo.root)
                self.assertEqual(version_only, narrow)
                paths = self.repo.git("diff", "--name-only", self.base, head).splitlines()
                plan = v.select(paths, version_only=version_only)
                self.assertEqual(plan["windows"], not narrow)
                self.assertFalse(plan["coverage"])

    def test_any_other_change_is_not(self):
        cases = {
            "dependency moved": {"Cargo.lock": bumped(VERSION_REPOSITORY["Cargo.lock"]).replace(
                'name = "serde"\nversion = "0.1.4"', 'name = "serde"\nversion = "0.1.5"')},
            "dependency requirement": {"hosts/tizen-nsh/Cargo.toml": bumped(
                VERSION_REPOSITORY["hosts/tizen-nsh/Cargo.toml"]).replace('x = { version = "0.1.4" }', 'x = { version = "0.1.5" }')},
            "nested JSON version": {"crates/iptv-app/nsh.json": bumped(VERSION_REPOSITORY["crates/iptv-app/nsh.json"]).replace(
                '    "version": "0.1.4"', '    "version": "0.1.5"')},
            "other edit": {"Cargo.toml": bumped(VERSION_REPOSITORY["Cargo.toml"]).replace('"2024"', '"2021"')},
            "code": {"crates/a/src/lib.rs": "pub fn a() { /* changed */ }\n"},
            "new lockfile": {"fuzz/Cargo.lock": "version = 4\n"},
            "lock version without the manifest": {"Cargo.toml": VERSION_REPOSITORY["Cargo.toml"]},
            "probe version left behind": {"experiments/meow-rs/Cargo.lock": VERSION_REPOSITORY["experiments/meow-rs/Cargo.lock"]},
            "a version file left behind": {"Cargo.lock": VERSION_REPOSITORY["Cargo.lock"]},
            "manifest version left behind": {"hosts/tizen-nsh/Cargo.toml": VERSION_REPOSITORY["hosts/tizen-nsh/Cargo.toml"]},
            "invalid JSON": {"crates/iptv-app/nsh.json": bumped(VERSION_REPOSITORY["crates/iptv-app/nsh.json"]).replace(
                '"version": "0.1.5",', '"version": "0.1.5"')},
        }
        for name, change in cases.items():
            with self.subTest(name):
                self.repo.git("reset", "-q", "--hard", self.base)
                self.assertFalse(v.version_bump_only(self.base, self.bump(**change), self.repo.root))
        self.repo.git("reset", "-q", "--hard", self.base)
        self.assertFalse(v.version_bump_only(self.base, self.repo.commit({"CHANGELOG.md": "# Changes\n"}, "doc"),
                                             self.repo.root))

    def test_a_version_only_plan_runs_linux_host_checks_and_helpers(self):
        paths = [*(path for path in VERSION_REPOSITORY if path != "crates/a/src/lib.rs"), "fuzz/Cargo.lock",
                 "tools/ci/package.Cargo.lock"]
        ordinary = v.select(paths)
        self.assertTrue(ordinary["windows"] and ordinary["android"] and ordinary["fuzz"])
        plan = v.select(paths, version_only=True)
        self.assertEqual([lane for lane in v.LANES if plan[lane]], ["host"])
        self.assertEqual((plan["macos_host"], plan["macos_app"], plan["helpers_full"], plan["version_only"]),
                         ("skip", False, True, True))
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(v.gate(plan, needs), [])
        self.assertEqual(v.select(paths, draft=True, version_only=True)["deferred"], [])
        for corrupt in ({"windows": True}, {"macos_host": "host"}, {"version_only": "yes"}, {"tier": "full"}, {"host": False}):
            with self.subTest(corrupt=corrupt):
                self.assertIn("version-only selection is missing or invalid", v.gate({**plan, **corrupt}, needs))
        for paths, options in ((["crates/a/src/lib.rs"], {}), (["Cargo.toml"], {"tier": "full"})):
            with self.subTest(paths=paths), self.assertRaises(ValueError):
                v.select(paths, version_only=True, **options)

    def test_a_version_only_ready_run_can_reuse_the_drafts_linux_checks(self):
        evidence = {"run_id": 1, "attempt": 1, "head_sha": "a" * 40, "lanes": ["host-linux"]}
        plan = v.select(["Cargo.toml", v.COVERAGE_FLOORS], version_only=True, draft_reuse=evidence)
        self.assertFalse(plan["host"])
        self.assertEqual(plan["draft_reused"], evidence)
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_lookup_uses_the_whole_pull_request_and_fails_toward_the_ordinary_plan(self):
        head = self.bump()
        environment = {"EVENT": "pull_request", "BASE_SHA": self.base, "HEAD_SHA": head}
        stderr = io.StringIO()
        with redirect_stderr(stderr):
            self.assertTrue(v.lookup_version_only(environment, self.repo.root))
            self.assertFalse(v.lookup_version_only({**environment, "EVENT": "push"}, self.repo.root))
            self.assertFalse(v.lookup_version_only({**environment, "BASE_SHA": "9" * 40}, self.repo.root))
        self.assertIn("::warning::Not treating this pull request as a version bump", stderr.getvalue())

    def test_the_real_bump_tool_output_is_version_only(self):
        # The last release commit (#550) in this repository's history, when available.
        try:
            commit = subprocess.check_output(["git", "rev-parse", "--verify", "-q", "ce790fcc^{commit}"],
                                             cwd=v.ROOT, text=True).strip()
        except subprocess.CalledProcessError:
            self.skipTest("shallow checkout without the 0.1.15 release commit")
        self.assertTrue(v.version_bump_only(f"{commit}^1", commit))
        self.assertFalse(v.version_bump_only(f"{commit}^1^1", commit))


def master_run(identifier, head_sha, **changes):
    return {"id": identifier, "run_attempt": 1, "event": "push", "head_branch": "master", "path": v.WORKFLOW,
            "repository": {"full_name": REPOSITORY}, "head_repository": {"full_name": REPOSITORY},
            "status": "completed", "conclusion": "success", "head_sha": head_sha,
            "created_at": f"2026-12-01T10:{identifier % 60:02}:00Z", **changes}


class MasterGitHub(FakeGitHub):
    """Synthetic master push runs, plus the PR runs FakeGitHub serves."""

    def __init__(self, master_sha, parent_sha, tree, runs):
        super().__init__(master_sha)
        self.commit = {"sha": master_sha, "tree": {"sha": tree}, "parents": [{"sha": parent_sha}]}
        self.master_runs = runs
        self.runs = [pr_run(head_commit={"id": HEAD_SHA, "tree_id": tree})]
        self.parent_sha = parent_sha

    def __call__(self, path, paginate=False):
        if "branch=master&event=push" in path:
            self.calls.append(path)
            if self.fail and self.fail in path:
                raise OSError("synthetic GitHub API failure")
            assert "status=success" in path, path
            return {"workflow_runs": self.master_runs}
        if path.endswith(f"compare/{self.parent_sha}...{HEAD_SHA}?per_page=1"):
            self.calls.append(path)
            return self.comparison
        return super().__call__(path, paginate)


class ScopedMaster(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = IncrementalRepository.__new__(IncrementalRepository)
        self.repo.root = Path(directory.name)
        self.repo.git("init", "-q", "-b", "master")
        self.released = self.repo.commit(VERSION_REPOSITORY, "release 0.1.4")
        self.repo.git("tag", "v0.1.4")
        self.validated = self.repo.commit({"docs/ci.md": "# CI\n"}, "validated")
        self.head = self.repo.commit({"crates/a/src/lib.rs": "pub fn a() { /* merged */ }\n"}, "merge")
        self.stderr = io.StringIO()

    def github(self, runs=None, pull_base=None):
        tree = self.repo.git("rev-parse", f"{self.head}^{{tree}}")
        github = MasterGitHub(self.head, self.repo.sha("HEAD^1"), tree,
                              [master_run(80, self.validated)] if runs is None else runs)
        github.runs[0]["pull_requests"] = [{"number": 7, "base": {
            "ref": "master", "sha": pull_base or self.released,
            "repo": {"url": f"https://api.github.com/repos/{REPOSITORY}"}}}]
        return github

    def lookup(self, github=None, **changes):
        environment = {"SCOPED_MASTER": "true", "EVENT": "push", "GITHUB_REPOSITORY": REPOSITORY,
                       "HEAD_SHA": self.head, **changes}
        with redirect_stderr(self.stderr):
            return v.lookup_scoped_master(environment, github or self.github(), self.repo.root)

    def test_a_push_plans_what_changed_since_validated_master(self):
        github = self.github()
        github.runs = []
        record = self.lookup(github)
        self.assertEqual(record, {"base": self.validated, "run_id": 80, "paths": ["crates/a/src/lib.rs"], "pr_run": None})
        plan = v.select(record["paths"], master=record)
        ordinary = v.select(record["paths"])
        self.assertEqual({key: value for key, value in plan.items() if key != "master"},
                         {**ordinary, "advisories": True})
        self.assertEqual((plan["tier"], plan["candidate_build"], plan["master"]), ("pr", False, record))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])

    def test_unvalidated_master_commits_stay_in_the_plan(self):
        # The run of the commit in between failed or was replaced while pending.
        middle = self.head
        self.head = self.repo.commit({"tools/ci/test-sbom.py": "# synthetic\n"}, "next merge")
        github = self.github()
        github.master_runs = [master_run(80, self.validated), master_run(81, middle, conclusion="failure")]
        record = self.lookup(github)
        self.assertEqual((record["base"], record["paths"], record["pr_run"]),
                         (self.validated, ["crates/a/src/lib.rs", "tools/ci/test-sbom.py"], None))

    def test_a_tree_its_ready_pull_request_run_passed_runs_no_lanes(self):
        record = self.lookup()
        self.assertEqual(record["pr_run"], {"run_id": 900, "attempt": 1})
        plan = v.select([], master=record)
        self.assertFalse(any(plan[lane] for lane in v.LANES))
        self.assertEqual(v.gate(plan, Aggregate.successful_needs(plan)), [])
        self.assertIn("a master commit its pull request run already tested still selects lanes",
                      v.gate({**v.select(record["paths"]), "master": record},
                             Aggregate.successful_needs(v.select(record["paths"]))))
        with self.assertRaises(ValueError):
            v.select(record["paths"], master=record)
        # Only when this commit's parent is the validated base: otherwise the PR run
        # never saw the unvalidated commits in between.
        github = self.github([master_run(80, self.released)])
        record = self.lookup(github)
        self.assertIsNone(record["pr_run"])
        self.assertEqual(record["paths"], ["crates/a/src/lib.rs", "docs/ci.md"])
        # A failed, draft or behind PR run never qualifies.
        github = self.github()
        github.comparison = {"status": "diverged", "behind_by": 1}
        self.assertIsNone(self.lookup(github)["pr_run"])
        # Nor one into another branch, another repository's master, or from a base
        # the validated commit does not contain: its plan saw another diff.
        for base in ({"ref": "staging"}, {"repo": {"url": "https://api.github.com/repos/example/other"}},
                     {"sha": self.head}, {"sha": "9" * 40}):
            with self.subTest(base=base):
                github = self.github()
                pull = github.runs[0]["pull_requests"][0]
                pull["base"] = {**pull["base"], **base}
                self.assertIsNone(self.lookup(github)["pr_run"])
        github = self.github()
        github.runs[0]["pull_requests"] = []
        self.assertIsNone(self.lookup(github)["pr_run"])

    def test_a_pending_release_builds_the_full_candidate(self):
        # The version changed in this push: tools/bump-version.py output, no tag yet.
        bump = self.head = self.repo.commit({path: bumped(text) for path, text in VERSION_REPOSITORY.items()}, "bump")
        self.assertIsNone(self.lookup())
        self.assertIn("v0.1.5 is not tagged yet", self.stderr.getvalue())
        # Fixes merged after the bump but before the tag still build candidates.
        self.head = self.repo.commit({"crates/a/src/lib.rs": "pub fn a() { /* fix */ }\n"}, "fix")
        self.assertIsNone(self.lookup())
        # The bump was tagged, but no run validated it: the version changed since validated master.
        self.repo.git("tag", "v0.1.5", bump)
        self.assertIsNone(self.lookup())
        self.assertIn("the workspace version changed since validated master", self.stderr.getvalue())
        # A fix tagged before its own master run was planned builds the candidate.
        self.repo.git("tag", "-d", "v0.1.5")
        self.validated = self.head
        self.head = self.repo.commit({"crates/a/src/lib.rs": "pub fn a() { /* tagged fix */ }\n"}, "tagged fix")
        self.repo.git("tag", "v0.1.5")
        self.assertIsNone(self.lookup(self.github([master_run(81, self.validated)])))
        self.assertIn("v0.1.5 already tags this commit", self.stderr.getvalue())
        # Once the candidate's master run passed, later pushes are scoped again.
        self.validated = self.head
        self.head = self.repo.commit({"docs/ci.md": "# CI notes\n"}, "after release")
        self.assertEqual(self.lookup(self.github([master_run(82, self.validated)]))["paths"], ["docs/ci.md"])

    def test_any_doubt_builds_the_full_candidate(self):
        cases = {
            "no validated master run": self.github([]),
            "only other branches, events or failures": self.github([
                master_run(80, self.validated, head_branch="feature"), master_run(81, self.validated, event="schedule"),
                master_run(82, self.validated, conclusion="failure"),
                master_run(83, self.validated, path=".github/workflows/ci.yml"),
                master_run(84, self.validated, head_repository={"full_name": "example/fork"})]),
            "validated commit is not an ancestor": self.github([master_run(80, "9" * 40)]),
        }
        for name, github in cases.items():
            with self.subTest(name):
                self.assertIsNone(self.lookup(github))
        github = self.github()
        github.fail = "branch=master"
        self.assertIsNone(self.lookup(github))
        self.assertIn("::warning::Building the full release candidate", self.stderr.getvalue())
        self.assertIsNone(self.lookup(HEAD_SHA="not-a-sha"))

    def test_switch_and_event_keep_todays_candidate(self):
        github = self.github()
        for changes in ({"SCOPED_MASTER": ""}, {"SCOPED_MASTER": "false"}, {"EVENT": "workflow_dispatch"}):
            with self.subTest(changes=changes):
                self.assertIsNone(self.lookup(github, **changes))
        self.assertEqual(github.calls, [])

    def test_the_record_is_checked_where_it_is_trusted(self):
        record = self.lookup()
        plan = v.select([], master=record)
        needs = Aggregate.successful_needs(plan)
        for bad in ({**record, "base": "short"}, {**record, "run_id": "80"}, {**record, "paths": ["b", "a"]},
                    {**record, "pr_run": {"run_id": 1}}, {**record, "extra": 1}):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    v.select([], master=bad)
                self.assertIn("invalid scoped master evidence", v.gate({**plan, "master": bad}, needs))
        for options in ({"tier": "release", "candidate_build": True}, {"draft": True}, {"version_only": True}):
            with self.subTest(options=options), self.assertRaises(ValueError):
                v.select([], master=record, **options)
        self.assertIn("a scoped master plan is a plain pull request tier plan",
                      v.gate({**plan, "candidate_build": True}, {**needs, "candidate": {"result": "success"}}))
        # Without PR evidence the gate recomputes the selection from the recorded paths.
        scoped = {**record, "pr_run": None}
        plan = v.select(scoped["paths"], master=scoped)
        needs = Aggregate.successful_needs(plan)
        self.assertEqual(v.gate(plan, needs), [])
        dropped = {**plan, **{lane: False for lane in v.LANES}, "fuzz": [], "macos_host": "skip", "macos_app": False,
                   "ios_on_host": False, "credentials_on_host": False}
        self.assertIn("a scoped master plan does not match the selection for its recorded paths",
                      v.gate(dropped, Aggregate.successful_needs(dropped)))


class Advisories(unittest.TestCase):
    def test_advisories_run_on_full_release_master_and_lockfile_or_deny_prs(self):
        for path in ("crates/iptv-core/src/guide.rs", "docs/ci.md", "tools/check.sh"):
            with self.subTest(pr_without_lockfile=path):
                self.assertFalse(v.select([path])["advisories"])
        for path in ("Cargo.lock", "tools/ci/package.Cargo.lock", "deny.toml"):
            with self.subTest(pr_with_advisory_input=path):
                self.assertTrue(v.select([path])["advisories"])
        # deny.toml is in NOTICES so runner lockfiles are also re-audited.
        deny_plan = v.select(["deny.toml"])
        for lane in ("host", "packages", "windows-package", "android"):
            self.assertTrue(deny_plan[lane], lane)
        for tier, options in (("full", {}), ("release", {}), ("release", {"candidate_build": True})):
            with self.subTest(tier=tier, options=options):
                self.assertTrue(v.select([], tier, **options)["advisories"])
        master = {"base": "a" * 40, "run_id": 80, "paths": ["crates/iptv-core/src/guide.rs"], "pr_run": None}
        scoped = v.select(master["paths"], master=master)
        self.assertEqual(scoped["tier"], "pr")
        self.assertTrue(scoped["advisories"])


class UnacquiredMacOSGate(unittest.TestCase):
    ENV = {"GH_TOKEN": "synthetic", "GITHUB_REPOSITORY": "teng-lin/patina-iptv",
           "GITHUB_RUN_ID": "9001", "GITHUB_RUN_ATTEMPT": "1"}

    @staticmethod
    def client(jobs, annotations):
        def fetch(path, paginate=False):
            if "/jobs?" in path:
                return [{"jobs": jobs}]
            for check_id, items in annotations.items():
                if f"check-runs/{check_id}/annotations" in path:
                    return [items]
            return [[]]
        return fetch

    def test_unacquired_macos_runner_only_names_cause_at_front_of_gate_errors(self):
        jobs = [
            {"id": 1, "name": "host / host-tests (ubuntu-24.04, core)", "status": "completed",
             "conclusion": "success", "labels": ["ubuntu-24.04"], "steps": [{"name": "Run"}]},
            {"id": 2, "name": "host / host-tests (macos-15)", "status": "completed",
             "conclusion": "cancelled", "labels": ["macos-15"], "steps": [],
             "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/42"},
            {"id": 3, "name": "validation", "status": "in_progress", "conclusion": None, "labels": ["ubuntu-24.04"]},
        ]
        annotations = {42: [{"annotation_level": "failure", "message": v.RUNNER_UNAVAILABLE}]}
        errors = v.diagnose_gate_failure(["selected host: cancelled"], self.ENV, self.client(jobs, annotations))
        self.assertEqual(errors[0], "macOS runner not acquired: re-run (host / host-tests (macos-15))")
        self.assertEqual(errors[1:], ["selected host: cancelled"])

    def test_real_failure_or_non_macos_cancellation_is_not_classified_as_unacquired_macos(self):
        cases = {
            "linux also failed": ([
                {"id": 1, "name": "host / host-tests (ubuntu-24.04, core)", "status": "completed",
                 "conclusion": "failure", "labels": ["ubuntu-24.04"], "steps": [{"name": "Run"}]},
                {"id": 2, "name": "host / host-tests (macos-15)", "status": "completed",
                 "conclusion": "cancelled", "labels": ["macos-15"], "steps": [],
                 "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/42"},
            ], {42: [{"annotation_level": "failure", "message": v.RUNNER_UNAVAILABLE}]}),
            "macos ran steps": ([
                {"id": 2, "name": "host / host-tests (macos-15)", "status": "completed",
                 "conclusion": "cancelled", "labels": ["macos-15"], "steps": [{"name": "Checkout"}],
                 "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/42"},
            ], {42: [{"annotation_level": "failure", "message": v.RUNNER_UNAVAILABLE}]}),
            "different annotation": ([
                {"id": 2, "name": "host / host-tests (macos-15)", "status": "completed",
                 "conclusion": "cancelled", "labels": ["macos-15"], "steps": [],
                 "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/42"},
            ], {42: [{"annotation_level": "failure", "message": "Canceled by user"}]}),
            "linux unacquired": ([
                {"id": 1, "name": "host / host-tests (ubuntu-24.04, core)", "status": "completed",
                 "conclusion": "cancelled", "labels": ["ubuntu-24.04"], "steps": [],
                 "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/42"},
            ], {42: [{"annotation_level": "failure", "message": v.RUNNER_UNAVAILABLE}]}),
        }
        for name, (jobs, annotations) in cases.items():
            with self.subTest(name):
                errors = v.diagnose_gate_failure(["selected host: failure"], self.ENV, self.client(jobs, annotations))
                self.assertEqual(errors, ["selected host: failure"])

    def test_missing_token_api_error_or_passing_gate_leaves_errors_unchanged(self):
        called = []

        def boom(*args, **kwargs):
            called.append(args)
            raise OSError("network unavailable")

        self.assertEqual(v.diagnose_gate_failure([], self.ENV, boom), [])
        self.assertEqual(called, [])
        self.assertEqual(v.diagnose_gate_failure(["selected host: failure"], {}, boom), ["selected host: failure"])
        self.assertEqual(called, [])
        self.assertEqual(v.diagnose_gate_failure(["selected host: failure"], self.ENV, boom),
                         ["selected host: failure"])
        self.assertEqual(len(called), 1)


# Real jobs of two past first-attempt PR runs, slimmed to what the waiver reads (owner decision 21): run 49636385991,
# whose macOS host job never got a runner, and run 49598150542, where a macOS test failed beside a cancelled smoke job.
PAST_RUNS = v.json.loads(r"""{"not_acquired": {"jobs": [{"id": 152874445629, "name": "host / host-tests (macos-15)", "status": "completed", "conclusion": "cancelled", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152874445629", "steps": []}, {"id": 152914839322, "name": "validation", "status": "completed", "conclusion": "failure", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152914839322", "steps": [{"name": "Require every selected lane to pass", "conclusion": "failure"}]}], "annotations": {"152874445629": [{"annotation_level": "failure", "message": "The job was not acquired by Runner of type hosted even after multiple attempts"}]}}, "real_failure": {"jobs": [{"id": 152734599750, "name": "host / host-tests (macos-15)", "status": "completed", "conclusion": "failure", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152734599750", "steps": [{"name": "step", "conclusion": null}, {"name": "step", "conclusion": null}]}, {"id": 152749432918, "name": "smoke / smoke (tablet, google_apis, pixel_tablet)", "status": "completed", "conclusion": "cancelled", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152749432918", "steps": []}, {"id": 152766967811, "name": "validation", "status": "completed", "conclusion": "failure", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152766967811", "steps": [{"name": "Require every selected lane to pass", "conclusion": "failure"}]}, {"id": 152772532642, "name": "matrix.context", "status": "completed", "conclusion": "cancelled", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152772532642", "steps": []}, {"id": 152772533238, "name": "seal-candidate", "status": "completed", "conclusion": "cancelled", "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/152772533238", "steps": []}], "annotations": {"152749432918": [{"annotation_level": "failure", "message": "Canceling since a higher priority waiting request for validation-pr-1011 exists"}], "152772532642": [], "152772533238": []}}}""")


class WaiveUnacquiredMacOSHost(unittest.TestCase):
    ENV = {**UnacquiredMacOSGate.ENV, "GITHUB_EVENT_NAME": "pull_request"}
    MAC = "host / host-tests (macos-15)"

    @staticmethod
    def past(name):
        record = PAST_RUNS[name]
        return record["jobs"], {int(job_id): items for job_id, items in record["annotations"].items()}

    @staticmethod
    def pr_plan(paths=("crates/iptv-core/src/guide.rs",), **options):
        return v.select(list(paths), **options)

    def waive(self, errors, plan, jobs, annotations):
        return v.waive_unacquired_macos_host(errors, plan, self.ENV, UnacquiredMacOSGate.client(jobs, annotations))

    def test_the_real_unacquired_run_is_waived_with_a_visible_note(self):
        plan = self.pr_plan()
        self.assertEqual(plan["macos_host"], "host")
        errors, notes = self.waive(["selected host: failure", "macOS host checks did not report success"], plan,
                                   *self.past("not_acquired"))
        self.assertEqual(errors, [])
        self.assertEqual(len(notes), 1)
        self.assertIn("macOS runner not acquired for host / host-tests (macos-15)", notes[0])
        self.assertIn("selected host: failure", notes[0])

    def test_the_application_harness_and_ios_evidence_of_that_job_are_waived_too(self):
        plan = self.pr_plan(("crates/iptv-app/src/lib.rs",))
        self.assertTrue(plan["macos_app"])
        errors = ["selected host: cancelled", "macOS host checks did not report success",
                  "selected macOS application harness did not report success"]
        self.assertEqual(self.waive(errors, plan, *self.past("not_acquired"))[0], [])

    def test_the_real_macos_test_failure_still_fails_the_gate(self):
        errors = ["selected host: failure", "macOS host checks did not report success"]
        kept, notes = self.waive(errors, self.pr_plan(), *self.past("real_failure"))
        self.assertEqual((kept, notes), (errors, []))

    def test_nothing_else_is_waived(self):
        jobs, annotations = self.past("not_acquired")
        errors = ["selected host: failure"]
        draft = v.select(["crates/iptv-core/src/guide.rs"], draft=True)
        master = {"base": "a" * 40, "run_id": 80, "paths": ["crates/iptv-core/src/guide.rs"], "pr_run": None}
        for name, plan in {
            "a draft": draft,
            "a full tier": v.select([], "full"),
            "a release tier": v.select([], "release"),
            "a master candidate": v.select([], "release", candidate_build=True),
            "a scoped master": v.select(master["paths"], master=master),
            "no macOS host selected": self.pr_plan(("docs/ci.md",)),
            "no plan": None,
        }.items():
            with self.subTest(name):
                self.assertEqual(self.waive(errors, plan, jobs, annotations), (errors, []))

    def test_only_a_pull_request_event_is_waived(self):
        errors = ["selected host: failure"]
        for event in ("merge_group", "workflow_dispatch", "push", "schedule", ""):
            with self.subTest(event):
                client = UnacquiredMacOSGate.client(*self.past("not_acquired"))
                self.assertEqual(v.waive_unacquired_macos_host(
                    errors, self.pr_plan(), {**self.ENV, "GITHUB_EVENT_NAME": event}, client), (errors, []))

    def test_an_error_the_macos_job_does_not_explain_keeps_the_gate_red(self):
        plan = self.pr_plan()
        for other in ("selected windows: failure", "change detection did not succeed",
                      "validation helper checks did not succeed", "selected packages: cancelled",
                      "selected credentials: missing successful host verification", "invalid selection for host"):
            with self.subTest(other):
                errors = ["selected host: failure", other]
                self.assertEqual(self.waive(errors, plan, *self.past("not_acquired")), (errors, []))

    def test_another_unsuccessful_job_or_a_missing_annotation_keeps_the_gate_red(self):
        jobs, annotations = self.past("not_acquired")
        errors = ["selected host: failure"]
        linux = {"id": 7, "name": "host / host-tests (ubuntu-24.04, core)", "status": "completed",
                 "conclusion": "failure", "steps": [{"name": "Run", "conclusion": "failure"}]}
        package = {"id": 8, "name": "packages / package (macos, macos-15)", "status": "completed",
                   "conclusion": "cancelled", "steps": [],
                   "check_run_url": "https://api.github.com/repos/teng-lin/patina-iptv/check-runs/8"}
        cases = {
            "a Linux failure": ([*jobs, linux], annotations),
            "an unacquired macOS package job": ([*jobs, package], {**annotations, 8: annotations[152874445629]}),
            "a generic cancel": (jobs, {152874445629: [{"annotation_level": "failure", "message": "Canceled"}]}),
            "no annotation": (jobs, {}),
        }
        for name, (case_jobs, case_annotations) in cases.items():
            with self.subTest(name):
                self.assertEqual(self.waive(errors, self.pr_plan(), case_jobs, case_annotations), (errors, []))

    def test_a_lookup_failure_or_a_passing_gate_changes_nothing(self):
        def boom(*args, **kwargs):
            raise OSError("network unavailable")

        errors = ["selected host: failure"]
        self.assertEqual(v.waive_unacquired_macos_host(errors, self.pr_plan(), self.ENV, boom), (errors, []))
        self.assertEqual(v.waive_unacquired_macos_host(errors, self.pr_plan(), {}, boom), (errors, []))
        self.assertEqual(v.waive_unacquired_macos_host([], self.pr_plan(), self.ENV, boom), ([], []))

    def test_the_gate_command_passes_with_a_warning_for_the_real_unacquired_run(self):
        plan = self.pr_plan()
        needs = Aggregate.successful_needs(plan)
        needs["host"]["result"] = "failure"
        del needs[plan["macos_host"]]["outputs"]["macos-host-verified"]
        with tempfile.TemporaryDirectory() as temp:
            summary, output = Path(temp) / "summary", Path(temp) / "output"
            output.touch()
            env = {"PLAN": v.json.dumps(plan), "NEEDS": v.json.dumps(needs), "GITHUB_STEP_SUMMARY": str(summary),
                   "GITHUB_OUTPUT": str(output), **self.ENV}
            # The job lookup is covered above; here the gate command is driven from its environment.
            with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(
                    v, "lookup_unacquired_macos_jobs", return_value=[self.MAC]), mock.patch.object(
                    v.sys, "argv", ["validation-plan.py", "gate"]), redirect_stderr(io.StringIO()) as stderr, \
                    redirect_stdout(io.StringIO()):
                self.assertEqual(v.main(), 0)
            self.assertIn("macOS runner not acquired for host / host-tests (macos-15)", summary.read_text())
            self.assertIn("macos_waived=true", output.read_text())
            self.assertIn("not acquired", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()
