#!/usr/bin/env python3
"""Read-only weekly CI stability reporter for Validation runs.

Inspects completed Validation workflow runs in a rolling window (including
earlier attempts of re-run workflows), excludes draft-only gate failures and
superseded cancellations, reads attempt-scoped failure-summary artifacts when
available, classifies unacquired macOS runners via check-run annotations, and
tracks whether the same commit later passed.

Never modifies workflows, never triggers re-runs, and never executes artifact
or log contents. Only posts a summary comment to the tracking issue (#496) when
explicitly invoked with --post (and without --dry-run).
"""
import argparse
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
import io
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import zipfile

REPOSITORY = "teng-lin/patina-iptv"
WORKFLOW = ".github/workflows/validation.yml"
DEFAULT_ISSUE = 496
DEFAULT_DAYS = 7
DEFAULT_MAX_RUNS = 500
MARKER = "<!-- patina-stability-report:v1 -->"
RUNNER_UNAVAILABLE = "The job was not acquired by Runner of type hosted even after multiple attempts"
GATE_PROXIES = {"validation", "seal-candidate", "android", "test (ubuntu-24.04)", "test (macos-15)"}
HEADLINE_EVENTS = {"pull_request", "push", "schedule", "merge_group"}
FAILED_CONCLUSIONS = {"failure", "timed_out"}
MAX_ARTIFACT_BYTES = 2 * 1024 * 1024

# Causes counted in the headline test/setup flake rate when the same commit later passed.
FLAKY_TEST_OR_SETUP_CAUSES = {
    "test_failure",
    "android_smoke",
    "setup_or_network",
    "packaging",
    "timeout",
    "other_failure",
}
RUNNER_CAUSES = {"unacquired_macos_runner", "unacquired_runner"}

BASELINE = {
    "window": "2026-11-29 11:10 UTC to 2026-12-02 03:50 UTC",
    "runs": 300,
    "unwanted_failed_lanes": 52,
    "unacquired_macos_lanes": 11,
    "flaky_test_jobs": 27,
    "open_flaky_jobs": 2,
    "plan_doc": "docs/plans/2026-12-01-ci-stability.md",
}

CAUSE_LABELS = {
    "test_failure": "Test failure",
    "android_smoke": "Android smoke",
    "unacquired_macos_runner": "Unacquired macOS runner",
    "unacquired_runner": "Unacquired runner",
    "setup_or_network": "Setup / network",
    "packaging": "Packaging / installer",
    "lint_or_compile": "Compile / Clippy / lint",
    "source_lint_test": "Source-scanning test",
    "advisory_or_policy": "Advisory / dependency policy",
    "helper_or_lint": "CI helpers / workflow lint",
    "timeout": "Job timeout",
    "other_failure": "Other failure",
}

HOST_TESTS_RE = re.compile(r"host-tests \(([^)]+)\)")


def parse_timestamp(value):
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.utcoffset() is None:
        raise ValueError(f"timestamp must include timezone: {value}")
    return parsed.astimezone(timezone.utc)


def format_timestamp(value):
    return value.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def api(path, method="GET", data=None, paginate=False, binary=False, repository=REPOSITORY):
    command = ["gh", "api", "--method", method]
    if paginate:
        command += ["--paginate", "--slurp"]
    command += [f"repos/{repository}/{path}"]
    if data is not None:
        command += ["--input", "-"]
    if binary:
        result = subprocess.run(command, capture_output=True, check=True, timeout=60)
        return result.stdout
    result = subprocess.run(
        command,
        input=None if data is None else json.dumps(data),
        text=True,
        capture_output=True,
        check=True,
        timeout=60,
    )
    return json.loads(result.stdout) if result.stdout.strip() else None


def is_macos_job(job):
    labels = job.get("labels") or ()
    if any(isinstance(label, str) and label.lower().startswith("macos") for label in labels):
        return True
    name = (job.get("name") or "").lower()
    return "macos" in name or name.startswith("ios /")


def platform_of(job):
    labels = [label.lower() for label in (job.get("labels") or ()) if isinstance(label, str)]
    name = (job.get("name") or "").lower()
    if any(label.startswith("macos") for label in labels) or "macos" in name or name.startswith("ios /"):
        return "macos"
    if any(label.startswith("windows") for label in labels) or "windows" in name:
        return "windows"
    if name.startswith("smoke /") or name.startswith("android /") or "android" in name:
        return "android"
    return "linux"


def expected_summary_artifact(job_name, attempt):
    """Map a Validation job name to its WS2A attempt-scoped failure-summary artifact name."""
    match = HOST_TESTS_RE.search(job_name or "")
    if match:
        parts = [part.strip() for part in match.group(1).split(",") if part.strip()]
        if parts:
            return f"failure-summary-{'-'.join(parts)}-{attempt}"
    lower = (job_name or "").lower()
    windows_part = re.fullmatch(r"windows / windows \((core|app)\)", lower)
    if windows_part:
        return f"failure-summary-windows-{windows_part[1]}-{attempt}"
    if lower == "windows / windows":
        return f"failure-summary-windows-{attempt}"
    if lower.startswith("packages /") and "macos" in lower:
        return f"failure-summary-macos-package-{attempt}"
    return None


def parse_failure_summary_zip(raw_bytes):
    """Safely extract and validate patina-failure-summary.json from an artifact zip."""
    try:
        with zipfile.ZipFile(io.BytesIO(raw_bytes)) as archive:
            for info in archive.infolist():
                if info.is_dir():
                    continue
                if Path(info.filename).name != "patina-failure-summary.json":
                    continue
                if info.file_size > MAX_ARTIFACT_BYTES:
                    return None
                payload = json.loads(archive.read(info).decode("utf-8", errors="replace"))
                if isinstance(payload, dict) and payload.get("schema_version") == 1:
                    return payload
    except (zipfile.BadZipFile, OSError, UnicodeError, ValueError):
        return None
    return None


def _single_line(text, limit=160):
    cleaned = " ".join(str(text).split())
    if len(cleaned) > limit:
        return cleaned[: limit - 3] + "..."
    return cleaned


def _md_cell(text, limit=120):
    return _single_line(text, limit=limit).replace("|", "\\|").replace("`", "'")


def first_failing_step(job):
    for step in job.get("steps") or ():
        if step.get("conclusion") in FAILED_CONCLUSIONS:
            return step.get("name") or job.get("conclusion") or "failed"
    return job.get("conclusion") or "failed"


def draft_gate_failure(job):
    if job.get("name") != "validation" or job.get("conclusion") != "failure":
        return False
    if first_failing_step(job) != "Require every selected lane to pass":
        return False
    for step in job.get("steps") or ():
        if step.get("name") == "Record draft-only deferral":
            return step.get("conclusion") == "success"
    # Older runs lack the marker step. Preserve the historical estimate for them.
    return True


def classify_from_summary(summary):
    failures = summary.get("failures") or []
    step = summary.get("step") or ""
    if failures and isinstance(failures[0], dict) and failures[0].get("test"):
        test_name = str(failures[0]["test"])
        panic = failures[0].get("panic")
        detail = f"{test_name} — {_single_line(panic, 120)}" if panic else test_name
        if test_name.startswith(("architecture::", "catalog_lint::")):
            return "source_lint_test", test_name, detail
        return "test_failure", test_name, detail
    step_lower = step.lower()
    if step_lower in ("app-wasm", "runtime-wasm", "web-adapters-wasm", "tizen-nsh-wasm"):
        return "lint_or_compile", step, step
    if any(token in step_lower for token in ("clippy", "format", "fmt", "rustdoc")):
        return "lint_or_compile", step or "lint", step or "lint"
    if any(token in step_lower for token in ("test", "scenario", "doctest", "wasm", "repair", "inspection", "busy-")):
        return "test_failure", step, step
    if any(token in step_lower for token in ("build", "check", "compile")):
        return "lint_or_compile", step, step
    return "other_failure", step or "check-plan", step or "check-plan"


def classify_from_job(job, step_name):
    job_lower = (job.get("name") or "").lower()
    step_lower = (step_name or "").lower()
    if any(token in step_lower for token in (
        "checkout", "setup", "rust-toolchain", "toolchain", "apt", "mirror",
        "cache", "download", "fetch", "minisign", "cargo-about", "install ", "mpv",
    )):
        return "setup_or_network"
    if any(token in step_lower for token in ("deny", "advisory", "audit")):
        return "advisory_or_policy"
    if job_lower.startswith("helpers") or job_lower == "plan":
        return "helper_or_lint"
    if job_lower.startswith("smoke /"):
        return "android_smoke"
    if job_lower.startswith(("packages /", "windows-package /", "android /", "candidate /")):
        if any(token in step_lower for token in ("host", "test", "scenario")):
            return "test_failure"
        return "packaging"
    if job_lower.startswith("coverage /"):
        if "coverage" in step_lower or "test" in step_lower:
            return "test_failure"
        return "setup_or_network"
    if any(token in step_lower for token in ("clippy", "format", "fmt", "lint", "rustdoc")):
        return "lint_or_compile"
    if any(token in step_lower for token in ("test", "check", "build", "smoke")):
        return "test_failure"
    if job.get("conclusion") == "timed_out":
        return "timeout"
    return "other_failure"


def _flatten_pages(pages, key=None):
    if pages is None:
        return []
    if isinstance(pages, dict):
        return list(pages.get(key, [])) if key else [pages]
    items = []
    for page in pages:
        if key and isinstance(page, dict):
            items.extend(page.get(key, []))
        elif isinstance(page, list):
            items.extend(page)
        elif page is not None:
            items.append(page)
    return items


def _check_run_annotations(job, client, repository):
    check_run_url = job.get("check_run_url")
    if not isinstance(check_run_url, str) or "/" not in check_run_url:
        return []
    try:
        check_id = int(check_run_url.rsplit("/", 1)[1])
        pages = client(f"check-runs/{check_id}/annotations?per_page=100", paginate=True, repository=repository)
    except (ValueError, subprocess.SubprocessError, OSError):
        return []
    return _flatten_pages(pages)


def _load_run_artifacts(run_id, cache, client, repository):
    if run_id not in cache:
        try:
            pages = client(f"actions/runs/{run_id}/artifacts?per_page=100", paginate=True, repository=repository)
            artifacts = _flatten_pages(pages, key="artifacts")
            cache[run_id] = {
                item["name"]: item
                for item in artifacts
                if isinstance(item, dict) and item.get("name") and not item.get("expired", False)
            }
        except (subprocess.SubprocessError, OSError, ValueError):
            cache[run_id] = {}
    return cache[run_id]


def _read_summary_artifact(run_id, artifact_name, artifact_cache, summary_cache, client, repository):
    cache_key = (run_id, artifact_name)
    if cache_key in summary_cache:
        return summary_cache[cache_key]
    artifacts = _load_run_artifacts(run_id, artifact_cache, client, repository)
    artifact = artifacts.get(artifact_name)
    if not artifact or not artifact.get("id"):
        summary_cache[cache_key] = None
        return None
    try:
        raw = client(f"actions/artifacts/{int(artifact['id'])}/zip", binary=True, repository=repository)
    except (subprocess.SubprocessError, OSError, ValueError):
        summary_cache[cache_key] = None
        return None
    parsed = parse_failure_summary_zip(raw) if isinstance(raw, (bytes, bytearray)) else None
    summary_cache[cache_key] = parsed
    return parsed


def attempt_jobs(run_id, attempt, client, repository):
    try:
        pages = client(f"actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100",
                       paginate=True, repository=repository)
        return _flatten_pages(pages, key="jobs")
    except (subprocess.SubprocessError, OSError, ValueError):
        return []


def record_timing(jobs, cancelled, waits, cancelled_seconds):
    for job in jobs:
        # Jobs cancelled before dispatch can have synthetic start/end times.
        if job.get("conclusion") == "skipped" or not job.get("runner_id"):
            continue
        try:
            started = parse_timestamp(job["started_at"])
            ended = parse_timestamp(job["completed_at"])
        except (KeyError, AttributeError, ValueError):
            continue
        if started > ended:
            continue
        # Compatibility checks run on Ubuntu even when named for a different OS.
        platform = "linux" if job.get("name") in GATE_PROXIES else platform_of(job)
        if cancelled:
            cancelled_seconds[platform] += (ended - started).total_seconds()
        try:
            created = parse_timestamp(job["created_at"])
        except (KeyError, AttributeError, ValueError):
            continue
        if created <= started:
            waits[platform].append((started - created).total_seconds())


def timing_summary(waits, cancelled_seconds, missing_runs):
    platforms = {}
    for platform in sorted(waits.keys() | cancelled_seconds.keys()):
        samples = waits[platform]
        # Nearest rank, consistent with validation-timeline.py.
        platforms[platform] = {
            "wait_samples": len(samples),
            "wait_p50_minutes": round(median(samples) / 60, 2) if samples else None,
            "wait_p90_minutes": round(sorted(samples)[(9 * len(samples) - 1) // 10] / 60, 2) if samples else None,
            "cancelled_run_minutes": round(cancelled_seconds[platform] / 60, 2),
        }
    return {"runs_without_jobs": missing_runs, "platforms": platforms}


def collect_report(
    since,
    until,
    client=api,
    repository=REPOSITORY,
    max_runs=DEFAULT_MAX_RUNS,
    runner_timing=False,
):
    """Collect Validation runs in [since, until] and return structured stability metrics."""
    since_utc = since.astimezone(timezone.utc)
    until_utc = until.astimezone(timezone.utc)
    query = f"actions/workflows/validation.yml/runs?created={format_timestamp(since_utc)}..{format_timestamp(until_utc)}&per_page=100"
    raw_runs = _flatten_pages(client(query, paginate=True, repository=repository), key="workflow_runs")

    runs = []
    for run in raw_runs:
        if run.get("status") != "completed":
            continue
        if run.get("path", "").partition("@")[0] != WORKFLOW:
            continue
        created_at = run.get("created_at")
        if not created_at:
            continue
        created_dt = parse_timestamp(created_at)
        if not (since_utc <= created_dt <= until_utc):
            continue
        runs.append(run)

    runs.sort(key=lambda item: (item["created_at"], int(item["id"])))
    matching_completed_runs = len(runs)
    truncated_runs = 0
    if max_runs is not None and len(runs) > max_runs:
        truncated_runs = len(runs) - max_runs
        runs = runs[-max_runs:]

    waits = defaultdict(list)
    cancelled_seconds = Counter()
    missing_runs = 0
    artifact_cache = {}
    summary_cache = {}

    excluded_draft_gates = 0
    excluded_superseded_cancellations = 0
    incomplete_runs = 0
    eligible_runs = []
    failed_lanes = []
    # Track passing points to classify confirmed flakes vs unrecovered failures:
    # - commit_passes[sha] = list of (completed_at, run_id, attempt)
    # - job_passes[(run_id, job_name)] = max attempt where job succeeded
    commit_passes = {}
    job_passes = {}

    for run in runs:
        run_id = int(run["id"])
        latest_attempt = max(1, int(run.get("run_attempt") or 1))
        event = run.get("event") or "unknown"
        head_sha = run.get("head_sha") or ""
        created_at = run["created_at"]
        run_completed_at = run.get("updated_at") or created_at
        run_url = run.get("html_url") or f"https://github.com/{repository}/actions/runs/{run_id}"

        # Inherited jobs can have rewritten timestamps on reruns.
        timed_jobs = None
        if runner_timing and latest_attempt == 1 and run.get("conclusion") != "skipped":
            timed_jobs = attempt_jobs(run_id, 1, client, repository)
            if not timed_jobs:
                missing_runs += 1
            record_timing(timed_jobs, run.get("conclusion") == "cancelled", waits, cancelled_seconds)

        # Fast path: single-attempt runs that succeeded, were cancelled, or were skipped.
        if latest_attempt == 1:
            conclusion = run.get("conclusion")
            if conclusion == "success":
                commit_passes.setdefault(head_sha, []).append((run_completed_at, run_id, 1))
                if event in HEADLINE_EVENTS:
                    eligible_runs.append({
                        "run_id": run_id,
                        "event": event,
                        "head_sha": head_sha,
                        "created_at": created_at,
                        "attempt1_failed": False,
                    })
                continue
            if conclusion == "cancelled":
                excluded_superseded_cancellations += 1
                continue
            if conclusion == "skipped":
                continue

        attempt_records = []
        for attempt in range(1, latest_attempt + 1):
            if attempt == latest_attempt:
                attempt_meta = run
            else:
                try:
                    attempt_meta = client(f"actions/runs/{run_id}/attempts/{attempt}", repository=repository) or {}
                except (subprocess.SubprocessError, OSError, ValueError):
                    continue
            if attempt_meta.get("status", "completed") != "completed":
                continue
            attempt_conclusion = attempt_meta.get("conclusion")
            attempt_completed_at = attempt_meta.get("updated_at") or attempt_meta.get("created_at") or created_at
            if attempt_conclusion == "success":
                commit_passes.setdefault(head_sha, []).append((attempt_completed_at, run_id, attempt))
                attempt_records.append({
                    "attempt": attempt,
                    "conclusion": "success",
                    "draft_gate_only": False,
                    "superseded_cancelled": False,
                    "lanes": [],
                })
                continue
            if attempt_conclusion == "skipped":
                continue

            jobs = timed_jobs if timed_jobs is not None else attempt_jobs(run_id, attempt, client, repository)

            for job in jobs:
                if job.get("conclusion") == "success" and job.get("name"):
                    prev = job_passes.get((run_id, job["name"]), 0)
                    if attempt > prev:
                        job_passes[(run_id, job["name"])] = attempt

            primary_jobs = [job for job in jobs if job.get("name") not in GATE_PROXIES]
            is_draft_gate_only = (
                event == "pull_request"
                and attempt_conclusion == "failure"
                and all(job.get("conclusion") in ("success", "skipped") for job in primary_jobs)
                and any(draft_gate_failure(job) for job in jobs)
            )
            # A gate can fail on its own. Prefer the underlying lane when it failed too.
            gates = [job for job in jobs if job.get("name") in ("validation", "seal-candidate")
                     and job.get("conclusion") in FAILED_CONCLUSIONS]
            gates.sort(key=lambda job: job["name"] != "validation")
            attempt_lanes = []

            for job in primary_jobs + gates:
                if job.get("name") in GATE_PROXIES and (
                    attempt_lanes or is_draft_gate_only or attempt_conclusion not in FAILED_CONCLUSIONS
                ):
                    continue
                job_conclusion = job.get("conclusion")
                if job_conclusion in ("success", "skipped", None):
                    continue
                job_name = job.get("name") or "unknown"
                job_id = int(job["id"]) if job.get("id") is not None else 0
                job_url = job.get("html_url") or f"{run_url}/job/{job_id}"
                platform = platform_of(job)

                if job_conclusion == "cancelled":
                    if job.get("steps") == []:
                        annotations = _check_run_annotations(job, client, repository)
                        failure_messages = [
                            ann.get("message")
                            for ann in annotations
                            if ann.get("annotation_level") == "failure"
                        ]
                        if RUNNER_UNAVAILABLE in failure_messages:
                            cause = "unacquired_macos_runner" if is_macos_job(job) else "unacquired_runner"
                            first_failure = (
                                "macOS runner not acquired"
                                if cause == "unacquired_macos_runner"
                                else "runner not acquired"
                            )
                            attempt_lanes.append({
                                "run_id": run_id,
                                "attempt": attempt,
                                "event": event,
                                "head_sha": head_sha,
                                "created_at": created_at,
                                "completed_at": job.get("completed_at") or attempt_completed_at,
                                "run_url": run_url,
                                "job_id": job_id,
                                "job_name": job_name,
                                "job_url": job_url,
                                "platform": platform,
                                "cause": cause,
                                "first_failure": first_failure,
                                "detail": first_failure,
                                "source": "annotation",
                            })
                    continue

                if job_conclusion not in FAILED_CONCLUSIONS:
                    continue

                artifact_name = expected_summary_artifact(job_name, attempt)
                summary = (
                    _read_summary_artifact(run_id, artifact_name, artifact_cache, summary_cache, client, repository)
                    if artifact_name
                    else None
                )
                if summary is not None:
                    cause, first_failure, detail = classify_from_summary(summary)
                    source = "artifact"
                else:
                    step_name = first_failing_step(job)
                    cause = classify_from_job(job, step_name)
                    first_failure = step_name
                    detail = step_name
                    source = "job_step"

                attempt_lanes.append({
                    "run_id": run_id,
                    "attempt": attempt,
                    "event": event,
                    "head_sha": head_sha,
                    "created_at": created_at,
                    "completed_at": job.get("completed_at") or attempt_completed_at,
                    "run_url": run_url,
                    "job_id": job_id,
                    "job_name": job_name,
                    "job_url": job_url,
                    "platform": platform,
                    "cause": cause,
                    "first_failure": first_failure,
                    "detail": detail,
                    "source": source,
                })

            is_superseded_cancelled = attempt_conclusion == "cancelled" and not attempt_lanes

            attempt_records.append({
                "attempt": attempt,
                "conclusion": attempt_conclusion,
                "draft_gate_only": is_draft_gate_only,
                "superseded_cancelled": is_superseded_cancelled,
                "lanes": attempt_lanes,
            })

            if not is_draft_gate_only and not is_superseded_cancelled:
                failed_lanes.extend(attempt_lanes)

        if not attempt_records:
            incomplete_runs += 1
            continue
        if all(record["superseded_cancelled"] for record in attempt_records):
            excluded_superseded_cancellations += 1
            continue
        if all(record["draft_gate_only"] for record in attempt_records):
            excluded_draft_gates += 1
            continue
        if event in HEADLINE_EVENTS:
            first_attempt = next((record for record in attempt_records if record["attempt"] == 1), None)
            if first_attempt is None:
                incomplete_runs += 1
            elif not first_attempt["draft_gate_only"] and not first_attempt["superseded_cancelled"]:
                eligible_runs.append({
                    "run_id": run_id,
                    "event": event,
                    "head_sha": head_sha,
                    "created_at": created_at,
                    "attempt1_failed": bool(first_attempt["lanes"]) or first_attempt["conclusion"] in FAILED_CONCLUSIONS,
                })

    # Determine whether each failed lane's commit later passed (confirmed flake vs unrecovered).
    for lane in failed_lanes:
        sha = lane["head_sha"]
        run_id = lane["run_id"]
        attempt = lane["attempt"]
        completed_at = lane["completed_at"]
        later_commit_pass = any(
            (pass_run_id == run_id and pass_attempt > attempt)
            or (pass_run_id != run_id and parse_timestamp(pass_completed_at) > parse_timestamp(completed_at))
            for pass_completed_at, pass_run_id, pass_attempt in commit_passes.get(sha, ())
        )
        later_job_pass = job_passes.get((run_id, lane["job_name"]), 0) > attempt
        recovered = later_commit_pass or later_job_pass
        lane["commit_later_passed"] = recovered
        lane["outcome"] = "confirmed flake" if recovered else "unrecovered"

    # Compute headline metrics on eligible ready PR / master runs.
    attempt1_lanes_by_run = {}
    for lane in failed_lanes:
        if lane["attempt"] == 1:
            attempt1_lanes_by_run.setdefault(lane["run_id"], []).append(lane)

    first_attempt_flake_runs = 0
    first_attempt_flake_or_runner_runs = 0
    first_attempt_unacquired_macos_runs = 0

    for eligible in eligible_runs:
        lanes = attempt1_lanes_by_run.get(eligible["run_id"], [])
        has_confirmed_test_or_setup_flake = any(
            lane["commit_later_passed"] and lane["cause"] in FLAKY_TEST_OR_SETUP_CAUSES
            for lane in lanes
        )
        has_unacquired_macos = any(lane["cause"] == "unacquired_macos_runner" for lane in lanes)
        has_confirmed_runner = any(
            lane["commit_later_passed"] and lane["cause"] in RUNNER_CAUSES
            for lane in lanes
        )
        if has_confirmed_test_or_setup_flake:
            first_attempt_flake_runs += 1
        if has_confirmed_test_or_setup_flake or has_confirmed_runner:
            first_attempt_flake_or_runner_runs += 1
        if has_unacquired_macos:
            first_attempt_unacquired_macos_runs += 1

    eligible_count = len(eligible_runs)
    headline_rate = (first_attempt_flake_runs / eligible_count * 100.0) if eligible_count else 0.0
    headline_with_runner_rate = (
        (first_attempt_flake_or_runner_runs / eligible_count * 100.0) if eligible_count else 0.0
    )

    cause_counts = {}
    platform_counts = {}
    recurring = Counter()
    for lane in failed_lanes:
        cause_bucket = cause_counts.setdefault(
            lane["cause"], {"total": 0, "confirmed_flake": 0, "unrecovered": 0}
        )
        cause_bucket["total"] += 1
        cause_bucket["confirmed_flake" if lane["commit_later_passed"] else "unrecovered"] += 1

        plat_bucket = platform_counts.setdefault(
            lane["platform"], {"total": 0, "confirmed_flake": 0, "unrecovered": 0}
        )
        plat_bucket["total"] += 1
        plat_bucket["confirmed_flake" if lane["commit_later_passed"] else "unrecovered"] += 1

        recurring[(lane["cause"], lane["first_failure"])] += 1

    top_recurring = [
        {"cause": cause, "first_failure": target, "count": count}
        for (cause, target), count in sorted(recurring.items(), key=lambda pair: (-pair[1], pair[0]))[:15]
    ]

    confirmed_flaky_lanes = sum(
        1 for lane in failed_lanes if lane["commit_later_passed"] and lane["cause"] in FLAKY_TEST_OR_SETUP_CAUSES
    )
    unacquired_macos_lanes = sum(1 for lane in failed_lanes if lane["cause"] == "unacquired_macos_runner")
    unrecovered_lanes = sum(1 for lane in failed_lanes if not lane["commit_later_passed"])

    return {
        "schema_version": 1,
        "repository": repository,
        "window": {
            "since": format_timestamp(since_utc),
            "until": format_timestamp(until_utc),
        },
        "counts": {
            "matching_completed_runs": matching_completed_runs,
            "total_completed_runs": len(runs),
            "truncated_runs": truncated_runs,
            "incomplete_runs": incomplete_runs,
            "excluded_draft_gates": excluded_draft_gates,
            "excluded_superseded_cancellations": excluded_superseded_cancellations,
            "eligible_ready_pr_or_master_runs": eligible_count,
            "first_attempt_confirmed_flake_runs": first_attempt_flake_runs,
            "first_attempt_confirmed_flake_rate_pct": round(headline_rate, 2),
            "first_attempt_confirmed_flake_or_runner_runs": first_attempt_flake_or_runner_runs,
            "first_attempt_confirmed_flake_or_runner_rate_pct": round(headline_with_runner_rate, 2),
            "first_attempt_unacquired_macos_runs": first_attempt_unacquired_macos_runs,
            "total_failed_lanes": len(failed_lanes),
            "confirmed_flaky_lanes": confirmed_flaky_lanes,
            "unacquired_macos_lanes": unacquired_macos_lanes,
            "unrecovered_lanes": unrecovered_lanes,
        },
        **({"runner_timing": timing_summary(waits, cancelled_seconds, missing_runs)} if runner_timing else {}),
        "baseline": BASELINE,
        "by_cause": cause_counts,
        "by_platform": platform_counts,
        "top_recurring": top_recurring,
        "failed_lanes": failed_lanes,
    }


def render_markdown(report, max_details=50):
    counts = report["counts"]
    window = report["window"]
    baseline = report["baseline"]

    coverage_notes = []
    if counts.get("truncated_runs"):
        coverage_notes.append(
            f"truncated to newest **{counts['total_completed_runs']}** of "
            f"**{counts['matching_completed_runs']}** matching runs"
        )
    if counts.get("incomplete_runs"):
        coverage_notes.append(
            f"**{counts['incomplete_runs']}** run(s) omitted from first-attempt metrics because attempt 1 metadata was unavailable"
        )

    lines = [
        MARKER,
        f"## Weekly CI stability report ({window['since']} to {window['until']})",
        "",
        (
            f"Scanned **{counts['total_completed_runs']}** completed Validation runs "
            f"(excluded **{counts['excluded_draft_gates']}** likely draft-only gates and "
            f"**{counts['excluded_superseded_cancellations']}** superseded cancellations)."
            + (f" Note: {'; '.join(coverage_notes)}." if coverage_notes else "")
        ),
        "",
        "### Headline metrics",
        "",
        "| Metric | Value |",
        "| --- | ---: |",
        f"| Ready PR / master runs in window | {counts['eligible_ready_pr_or_master_runs']} |",
        (
            f"| First-attempt failures from confirmed test/setup flakes | "
            f"{counts['first_attempt_confirmed_flake_runs']} ({counts['first_attempt_confirmed_flake_rate_pct']:.1f}%) |"
        ),
        (
            f"| First-attempt failures incl. confirmed runner acquisition loss | "
            f"{counts['first_attempt_confirmed_flake_or_runner_runs']} "
            f"({counts['first_attempt_confirmed_flake_or_runner_rate_pct']:.1f}%) |"
        ),
        f"| Failed lane jobs (all attempts) | {counts['total_failed_lanes']} |",
        f"| Confirmed flaky lane jobs (test/setup/packaging/smoke) | {counts['confirmed_flaky_lanes']} |",
        f"| Unacquired macOS runner lanes | {counts['unacquired_macos_lanes']} |",
        f"| Unrecovered failed lane jobs | {counts['unrecovered_lanes']} |",
        "",
        (
            f"Baseline (`{baseline['plan_doc']}`, {baseline['window']}, {baseline['runs']} runs): "
            f"**{baseline['unwanted_failed_lanes']}** unwanted failed lane jobs "
            f"(**{baseline['flaky_test_jobs']}** flaky test jobs, **{baseline['open_flaky_jobs']}** open) "
            f"+ **{baseline['unacquired_macos_lanes']}** unacquired macOS lanes."
        ),
    ]

    if "runner_timing" in report:
        timing = report["runner_timing"]
        lines += [
            "",
            "### Runner timing for single-attempt runs",
            "",
            "Wait spans job creation to start, including scheduling. Minutes on cancelled runs sum execution "
            "across assigned jobs with valid timestamps, including jobs that finished before cancellation.",
            f"Runs without job data: {timing['runs_without_jobs']}.",
            "",
            "| Platform | Wait samples | Median wait (min) | P90 wait (min) | Minutes on cancelled runs |",
            "| --- | ---: | ---: | ---: | ---: |",
        ]
        for platform, stats in timing["platforms"].items():
            p50 = stats["wait_p50_minutes"] if stats["wait_samples"] else "—"
            p90 = stats["wait_p90_minutes"] if stats["wait_samples"] else "—"
            lines.append(f"| {platform} | {stats['wait_samples']} | {p50} | {p90} | {stats['cancelled_run_minutes']} |")

    if report["by_cause"]:
        lines += [
            "",
            "### By cause",
            "",
            "| Cause | Total | Confirmed flake | Unrecovered |",
            "| --- | ---: | ---: | ---: |",
        ]
        for cause, stats in sorted(report["by_cause"].items(), key=lambda pair: (-pair[1]["total"], pair[0])):
            label = CAUSE_LABELS.get(cause, cause)
            lines.append(
                f"| {label} | {stats['total']} | {stats['confirmed_flake']} | {stats['unrecovered']} |"
            )

    if report["by_platform"]:
        lines += [
            "",
            "### By platform",
            "",
            "| Platform | Total | Confirmed flake | Unrecovered |",
            "| --- | ---: | ---: | ---: |",
        ]
        for platform, stats in sorted(report["by_platform"].items(), key=lambda pair: (-pair[1]["total"], pair[0])):
            lines.append(
                f"| {platform} | {stats['total']} | {stats['confirmed_flake']} | {stats['unrecovered']} |"
            )

    if report["top_recurring"]:
        lines += [
            "",
            "### Top recurring failures",
            "",
            "| Count | Cause | First failing test or step |",
            "| ---: | --- | --- |",
        ]
        for item in report["top_recurring"]:
            label = CAUSE_LABELS.get(item["cause"], item["cause"])
            lines.append(f"| {item['count']} | {label} | `{_md_cell(item['first_failure'], 100)}` |")

    if report["failed_lanes"]:
        lines += [
            "",
            "### Failed lanes",
            "",
            "| Run / attempt | Event | Commit | Platform | Lane | Cause | First failure | Outcome |",
            "| --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
        ordered = sorted(
            report["failed_lanes"],
            key=lambda item: (item["created_at"], item["run_id"], item["attempt"]),
            reverse=True,
        )
        for lane in ordered[:max_details]:
            short_sha = lane["head_sha"][:8] if lane["head_sha"] else "-"
            label = CAUSE_LABELS.get(lane["cause"], lane["cause"])
            lines.append(
                f"| [{lane['run_id']}]({lane['job_url']}) / {lane['attempt']} | {lane['event']} | `{short_sha}` | "
                f"{lane['platform']} | {_md_cell(lane['job_name'], 50)} | {label} | "
                f"`{_md_cell(lane['first_failure'], 80)}` | {lane['outcome']} |"
            )
        if len(ordered) > max_details:
            lines.append(f"\n_Showing {max_details} of {len(ordered)} failed lanes._")
    else:
        lines += ["", "No failed lanes recorded in this window."]

    return "\n".join(lines) + "\n"


def post_comment(issue, markdown, client=api, repository=REPOSITORY):
    return client(f"issues/{int(issue)}/comments", method="POST", data={"body": markdown}, repository=repository)


def main(argv=None, client=api, now=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--days", type=int, default=DEFAULT_DAYS, help="Rolling lookback window in days (default: 7)")
    parser.add_argument("--since", help="Explicit UTC start timestamp (ISO 8601)")
    parser.add_argument("--until", help="Explicit UTC end timestamp (ISO 8601)")
    parser.add_argument("--repository", default=REPOSITORY, help=f"GitHub repository (default: {REPOSITORY})")
    parser.add_argument("--issue", type=int, default=DEFAULT_ISSUE, help=f"Issue number for --post (default: {DEFAULT_ISSUE})")
    parser.add_argument("--max-runs", type=int, default=DEFAULT_MAX_RUNS, help="Maximum completed runs to inspect")
    parser.add_argument("--runner-timing", action="store_true",
                        help="Measure waits and cancelled work (fetches jobs even for successful and cancelled runs)")
    parser.add_argument("--post", action="store_true", help="Post the report as a comment on --issue")
    parser.add_argument("--dry-run", action="store_true", help="Print the report without posting even if --post is set")
    parser.add_argument("--json", dest="json_path", help="Optional path to write structured JSON output")
    parser.add_argument("--markdown", dest="markdown_path", help="Optional path to write Markdown output")
    args = parser.parse_args(argv)

    if args.days < 1:
        parser.error("--days must be at least 1")

    until_dt = parse_timestamp(args.until) if args.until else (now or datetime.now(timezone.utc))
    since_dt = parse_timestamp(args.since) if args.since else (until_dt - timedelta(days=args.days))
    if since_dt >= until_dt:
        parser.error("--since must be earlier than --until")

    report = collect_report(
        since=since_dt,
        until=until_dt,
        client=client,
        repository=args.repository,
        max_runs=args.max_runs,
        runner_timing=args.runner_timing,
    )
    markdown = render_markdown(report)

    if args.json_path:
        path = Path(args.json_path)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.markdown_path:
        path = Path(args.markdown_path)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(markdown, encoding="utf-8")

    summary_env = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_env:
        summary_path = Path(summary_env)
        summary_path.parent.mkdir(parents=True, exist_ok=True)
        with summary_path.open("a", encoding="utf-8") as handle:
            handle.write(markdown)

    sys.stdout.write(markdown)

    if args.post and not args.dry_run:
        post_comment(args.issue, markdown, client=client, repository=args.repository)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
