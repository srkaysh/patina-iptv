#!/usr/bin/env python3
"""Keep a ledger of the tests and steps that fail on master, by name.

Runs after every completed master push or scheduled Validation run, from the
trusted default branch. It reconciles the recent attempts of both events, so an
observer that GitHub replaced while it waited loses nothing. For every failed
job of an attempt not yet recorded it reads the job log as plain text (it never
runs anything from it) and records the tests that panicked (or the failed step
and its last output), any `seed=0x...`, missed coverage floors, and what the
same job did on the merged pull request's own Validation run. A failure that
passed on its pull request is the usual sign of a flaky test or a merge
interaction.

Each recorded attempt gets one comment on a bot-owned issue, posted before the
journal marks it recorded and found again by a hidden marker, so a retry never
loses or repeats it. The issue body ranks the last 30 days and holds the
journal. The ledger never re-runs, quarantines or closes anything.
"""
from collections import defaultdict
from datetime import datetime, timedelta, timezone
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess

REPOSITORY = "teng-lin/patina-iptv"
WORKFLOW = ".github/workflows/validation.yml"
MARKER = "<!-- patina-flaky-ledger:v1 -->"
STATE = re.compile(r"<!-- patina-flaky-ledger-state:(.+?) -->", re.S)
RUN_MARKER = "<!-- patina-flaky-ledger-run:{} -->"
TITLE = "CI: flaky test ledger"
BOT = "github-actions[bot]"
EVENTS = ("push", "schedule")
FAILED = ("failure", "timed_out")
# A job that reaches timeout-minutes, or whose runner never started, concludes `cancelled`;
# only its annotation tells it from a run cancelled for a newer one.
TIMEOUT = "exceeded the maximum execution time"
RUNNER_LOST = "was not acquired by Runner"
# Aggregate gates repeat their lanes' results. seal-candidate is recorded only when it failed on its own.
PROXIES = {"validation", "seal-candidate", "android", "test (ubuntu-24.04)", "test (macos-15)"}
RECENT = 20
PER_JOB = 20
WINDOW_DAYS = 30
KEEP_DAYS = 60
KEEP_ENTRIES = 200
KEEP_RUNS = 100
TABLE_ROWS = 40
COMMENT_ENTRIES = 40
# GitHub rejects issue bodies and comments over 65,536 characters.
MAX_BODY = 60_000
MAX_LOG_BYTES = 64 * 1024 * 1024
TIMESTAMP = re.compile(r"^﻿?\d{4}-\d\d-\d\dT[\d:.]+Z ", re.M)
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
FAILURES_LIST = re.compile(r"^failures:\n\n?((?:    \S+\n)+)", re.M)
LOCATION = re.compile(r"^(\S+?:\d+:\d+):?\s*(.*)$", re.S)
SEED = re.compile(r"\bseed=(0x[0-9a-fA-F]+)")
FLOOR = re.compile(r"^\s*([\w-]+): [\d.]+% < floor [\d.]+%", re.M)
EXIT = re.compile(r"^##\[error\]Process completed with exit code (\d+)\.?$", re.M)
ERROR = re.compile(r"^##\[error\](.+)$", re.M)
NOISE = re.compile(r"^(##\[|::|\s*$|Post job|Cleaning up)")
ERRORISH = re.compile(r"(?i)\b(error|fail|failed|cannot|could not|timed out|not found|denied|refused|locked|busy|unavailable)\b")
# cargo writes this to stderr between a panic line and its message when the outputs interleave.
CARGO_RERUN = re.compile(r"^error: test failed, to rerun pass ")

_SPEC = importlib.util.spec_from_file_location("check_plan", Path(__file__).with_name("check-plan.py"))
check_plan = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(check_plan)


def api(path, method="GET", data=None, paginate=False):
    command = ["gh", "api", "--method", method]
    if paginate:
        command += ["--paginate", "--slurp"]
    command += [f"repos/{REPOSITORY}/{path}"]
    if data is not None:
        command += ["--input", "-"]
    result = subprocess.run(command, input=None if data is None else json.dumps(data),
                            text=True, capture_output=True, check=True, timeout=60)
    return json.loads(result.stdout) if result.stdout.strip() else None


def job_log(job_id):
    """The job's log as text; "" once GitHub has expired it. Other errors raise, so the attempt is retried."""
    result = subprocess.run(["gh", "api", "--allow-escape-sequences",
                             f"repos/{REPOSITORY}/actions/jobs/{int(job_id)}/logs"],
                            capture_output=True, check=False, timeout=180)
    if result.returncode != 0:
        if re.search(rb"HTTP 4(04|10)", result.stderr):
            return ""
        raise RuntimeError(f"could not read the log of job {job_id}: {result.stderr.decode(errors='replace')[:200]}")
    # libtest prints the failures list last: keep the end of an oversized log.
    return result.stdout[-MAX_LOG_BYTES:].decode("utf-8", errors="replace")


def trusted(run):
    return (run.get("event") in EVENTS and run.get("head_branch") == "master"
            and run.get("path", "").partition("@")[0] == WORKFLOW
            and run.get("head_repository", {}).get("full_name") == REPOSITORY)


def clean(text):
    return ANSI.sub("", TIMESTAMP.sub("", text.replace("\r\n", "\n")))


def failures_in_log(text):
    """[(name, panic location, panic message)]. A panic outside the failed tests (a background
    thread) is named by its location, so unrelated ones are not counted together."""
    collector = check_plan.FailureCollector()
    for line in text.splitlines(True):
        collector.feed(line)
    listed = {name for block in FAILURES_LIST.findall(text) for name in block.split()}
    found = {}
    for failure in collector.failures():
        name, panic = failure["test"], failure["panic"] or ""
        match = LOCATION.match(panic)
        location, message = (match[1].replace("\\", "/"), match[2]) if match else ("", panic)
        if CARGO_RERUN.match(message):
            message = panic_message(text, name, message)
        if name not in listed and (listed or "::" not in name):
            name = f"{name} at {location}" if location else name
        found.setdefault(name, (location, " ".join(message.split())))
    return [(name, location, message) for name, (location, message) in found.items()]


def panic_message(text, name, fallback):
    """The first line after `name`'s panic that cargo's interleaved stderr did not write."""
    pattern = re.compile(rf"^thread '{re.escape(name)}'(?: \(\d+\))? panicked at [^\n]*\n((?:[^\n]*\n){{1,4}})", re.M)
    for block in pattern.findall(text):
        for line in block.splitlines():
            if line.strip() and not CARGO_RERUN.match(line):
                return line.strip()
    return fallback


def last_output(text):
    """What a failed step printed last, before its exit-code marker."""
    errors = [line for line in ERROR.findall(text) if not EXIT.match(f"##[error]{line}")]
    if errors:
        return errors[-1].strip()
    end = EXIT.search(text)
    lines = (text[:end.start()] if end else text).splitlines()
    useful = [line.strip() for line in lines if not NOISE.match(line)][-30:]
    errorish = [line for line in useful if ERRORISH.search(line)]
    last = (errorish or useful or [""])[-1]
    # Exit 124 is a `timeout` command's; the code says what the last line may not.
    return f"{last} (exit {end[1]})".strip() if end else last


def failed_step(job):
    steps = [step["name"] for step in job.get("steps") or []
             if step.get("conclusion") in FAILED or step.get("conclusion") == "cancelled"]
    return steps[0] if steps else "(no failed step recorded)"


def _job_key(name):
    base, _, rest = name.partition(" (")
    return base, [part.strip() for part in rest.rstrip(")").split(",") if part.strip()]


def same_job(pr_name, name):
    """PR plans split some lanes ("windows / windows (app)") that master runs whole, and the reverse.
    A job matches its parts and its whole, never a sibling part (app is not core)."""
    if pr_name == name:
        return True
    (pr_base, pr_parts), (base, parts) = _job_key(pr_name), _job_key(name)
    shorter = min(len(pr_parts), len(parts))
    return pr_base == base and pr_parts[:shorter] == parts[:shorter]


_ANNOTATIONS = {}


def cancelled_failure(job, client):
    """The failure annotation of a `cancelled` job that did not simply give way to a newer run:
    a timeout or a runner that never started. None for a superseded cancellation."""
    if job.get("conclusion") != "cancelled" or not job.get("check_run_url"):
        return None
    check = int(job["check_run_url"].rsplit("/", 1)[1])
    if check not in _ANNOTATIONS:
        pages = client(f"check-runs/{check}/annotations?per_page=100", paginate=True)
        _ANNOTATIONS[check] = [annotation for page in pages for annotation in page]
    for annotation in _ANNOTATIONS[check]:
        if annotation.get("annotation_level") == "failure" and annotation.get("message"):
            message = annotation["message"]
            if TIMEOUT in message or RUNNER_LOST in message:
                return message
    return None


def outcome(job, client):
    """success, failure, or None when the job did not run (skipped or superseded)."""
    if job["conclusion"] == "success":
        return "success"
    if job["conclusion"] in FAILED or cancelled_failure(job, client):
        return "failure"
    return None


def pull_request_runs(sha, client, cache):
    """(PR number, its own completed Validation runs, newest first) for a master commit, cached per commit."""
    if sha not in cache:
        pulls = [pull for pull in client(f"commits/{sha}/pulls") or []
                 if pull.get("merged_at") and pull.get("base", {}).get("ref") == "master"]
        if not pulls:
            cache[sha] = (None, [])
        else:
            pull = pulls[0]
            listed = client(f"actions/workflows/validation.yml/runs?head_sha={pull['head']['sha']}&per_page=30")
            # Only this PR's own runs count: a manual run, or another fork's PR, at the same commit
            # says nothing about its plan. GitHub drops `pull_requests` once a merged branch is
            # deleted, so the PR's head branch and repository identify its runs as well.
            head = (pull["head"].get("ref"), (pull["head"].get("repo") or {}).get("full_name"))
            runs = sorted((run for run in listed.get("workflow_runs", [])
                           if run.get("status") == "completed" and run.get("event") == "pull_request"
                           and (pull["number"] in {item.get("number") for item in run.get("pull_requests") or []}
                                or (run.get("head_branch"), (run.get("head_repository") or {}).get("full_name"))
                                == head)),
                          key=lambda run: (run["created_at"], run["id"]), reverse=True)
            cache[sha] = (pull["number"], runs)
    return cache[sha]


def on_pull_request(sha, job_name, client, cache):
    """(PR number or None, what the same job did on that PR's own Validation runs)."""
    number, runs = pull_request_runs(sha, client, cache)
    if number is None:
        return None, "no pull request"
    if not runs:
        return number, "no run"
    for run in runs:
        # A re-run of failed jobs keeps the earlier attempt's results for the rest: the newest
        # attempt that ran a matching job decides it.
        results = {}
        for attempt in range(int(run["run_attempt"]), 0, -1):
            key = ("jobs", run["id"], attempt)
            if key not in cache:
                pages = client(f"actions/runs/{int(run['id'])}/attempts/{attempt}/jobs?per_page=100", paginate=True)
                cache[key] = [job for page in pages for job in page["jobs"]]
            for job in cache[key]:
                if same_job(job["name"], job_name) and job["name"] not in results:
                    result = outcome(job, client)
                    if result:
                        results[job["name"]] = result
        if results:
            return number, "passed" if all(result == "success" for result in results.values()) else "failed"
    return number, "not run"


def failed_jobs(jobs, client):
    """The lanes that failed; when none did, the gate jobs that failed on their own."""
    failed = [job for job in jobs if outcome(job, client) == "failure"]
    lanes = [job for job in failed if job["name"] not in PROXIES]
    # The final gate repeats the seal's failure; the seal names the step that broke.
    return lanes or [job for job in failed if job["name"] == "seal-candidate"] or failed


def entries_for(attempt, jobs, client, read_log, cache=None):
    cache = {} if cache is None else cache
    entries = []
    for job in jobs:
        log = clean(read_log(job["id"]))
        pr, status = on_pull_request(attempt["head_sha"], job["name"], client, cache)
        base = {"run": attempt["id"], "attempt": attempt["run_attempt"], "job": job["name"], "job_id": job["id"],
                "sha": attempt["head_sha"][:12], "at": attempt["created_at"], "pr": pr, "on_pr": status, "seed": None}
        found = []
        tests = failures_in_log(log)
        for name, location, message in tests:
            seed = SEED.search(message)
            found.append(base | {"kind": "test", "name": name[:160], "detail": message[:200],
                                 "seed": seed[1] if seed else None})
        floors = list(FLOOR.finditer(log))
        for match in floors:
            found.append(base | {"kind": "step", "name": f"coverage floor: {match[1]}", "detail": match[0].strip()})
        if not tests and not floors:
            annotation = cancelled_failure(job, client) if job["conclusion"] == "cancelled" else None
            if annotation and RUNNER_LOST in annotation:
                how, detail = "runner never started for", annotation
            else:
                how = "timed out in" if annotation else "failed in"
                detail = last_output(log)
            found.append(base | {"kind": "step", "name": f"{job['name']}: {how} {failed_step(job)}",
                                 "detail": detail[:200]})
        # One broken merge can fail hundreds of tests; keep the history of every other failure.
        if len(found) > PER_JOB:
            found = found[:PER_JOB - 1] + [base | {"kind": "step", "detail": "",
                                                   "name": f"{job['name']}: {len(found) - PER_JOB + 1} more failures"}]
        entries += found
    return entries


def read_state(issue):
    match = STATE.search(issue.get("body") or "")
    if not match:
        raise ValueError("Ledger issue has no state journal; refusing to discard its history")
    state = json.loads(match[1])
    if not isinstance(state, dict) or not isinstance(state.get("entries"), list) \
            or not isinstance(state.get("runs"), list):
        raise ValueError("Invalid ledger state journal")
    return state


def _cell(text):
    return " ".join(str(text).split()).replace("|", "\\|").replace("`", "'")


def _code(text):
    # Backticks keep failure text from mentioning people or linking issues.
    return f"`{_cell(text)}`"


def _job_link(entry):
    return f"https://github.com/{REPOSITORY}/actions/runs/{entry['run']}/job/{entry['job_id']}"


def _stamp(moment):
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def body(state, now):
    since = _stamp(now - timedelta(days=WINDOW_DAYS))
    groups = defaultdict(list)
    for entry in state["entries"]:
        if entry["at"] >= since:
            groups[entry["name"]].append(entry)
    # A matrix failure or rerun can produce many entries for a single broken merge.
    commits = {name: len({entry["sha"] for entry in items}) for name, items in groups.items()}
    rows = sorted(groups.items(), key=lambda item: (-commits[item[0]], -len(item[1]), item[0]))
    lines = [MARKER, "Managed by the master Validation observer (`tools/ci/flaky-ledger.py`, docs/ci.md).", "",
             f"What failed in master Validation runs in the last {WINDOW_DAYS} days, by test (or by step when no "
             "test failed), ranked by distinct master commits affected. Multiple jobs or retries on one commit "
             "count as separate failures but only one affected commit. **Passed on PR** counts failures whose "
             "job passed on the merged pull request's own Validation run. This can indicate a flaky test or "
             "an interaction between merges. Each "
             "failed run also gets a comment below.", ""]
    if not rows:
        lines.append("Nothing has failed on master in this window.")
    else:
        lines += ["| Commits | Failures | Passed on PR | Test or step | Jobs | Last failure | Recent seeds |",
                  "|---:|---:|---:|---|---|---|---|"]
        for name, items in rows[:TABLE_ROWS]:
            newest = sorted(items, key=lambda entry: entry["at"], reverse=True)
            seeds = list(dict.fromkeys(entry["seed"] for entry in newest if entry["seed"]))[:3]
            jobs = sorted({entry["job"] for entry in items})
            passed = sum(entry["on_pr"] == "passed" for entry in items)
            lines.append(f"| {commits[name]} | {len(items)} | {passed} | {_code(name)} | "
                         f"{_cell(', '.join(jobs))} | [{newest[0]['at'][:10]}]({_job_link(newest[0])}) | "
                         f"{' '.join(_code(seed) for seed in seeds)} |")
        if len(rows) > TABLE_ROWS:
            lines.append(f"\n... and {len(rows) - TABLE_ROWS} more.")
    # Escaped so that no recorded text can end the HTML comment that holds the journal.
    journal = json.dumps(state, separators=(",", ":")).replace("<", "\\u003c").replace(">", "\\u003e")
    lines += ["", f"<!-- patina-flaky-ledger-state:{journal} -->"]
    return "\n".join(lines) + "\n"


def comment(attempt, entries):
    key = f"{attempt['id']}:{attempt['run_attempt']}"
    lines = [RUN_MARKER.format(key),
             f"Master Validation run [{attempt['id']}](https://github.com/{REPOSITORY}/actions/runs/{attempt['id']}) "
             f"(attempt {attempt['run_attempt']}, `{attempt['head_sha'][:9]}`, {attempt['created_at']}) failed:", ""]
    for entry in entries[:COMMENT_ENTRIES]:
        if entry["pr"] is None:
            origin = "no pull request"
        else:
            origin = {"passed": "**passed** on", "failed": "also failed on", "not run": "not run on",
                      "no run": "no Validation run on"}[entry["on_pr"]] + f" #{entry['pr']}"
        seed = f", seed {_code(entry['seed'])}" if entry["seed"] else ""
        detail = f": {_code(entry['detail'])}" if entry["detail"] else ""
        lines.append(f"- {_code(entry['name'])} in [{_cell(entry['job'])}]({_job_link(entry)}), {origin}{seed}{detail}")
    if len(entries) > COMMENT_ENTRIES:
        lines.append(f"- ... and {len(entries) - COMMENT_ENTRIES} more; see the run.")
    text = "\n".join(lines) + "\n"
    return text if len(text) <= MAX_BODY else text[:MAX_BODY] + "\n... (truncated)\n"


def find_issue(client):
    issues = [issue for page in client("issues?state=all&creator=github-actions%5Bbot%5D&per_page=100",
                                       paginate=True)
              for issue in page if MARKER in (issue.get("body") or "") and "pull_request" not in issue]
    if len(issues) > 1:
        raise ValueError("Duplicate flaky ledgers require manual reconciliation")
    return issues[0] if issues else None


def recent_attempts(event, client, known=()):
    """Completed attempts of recent trusted master runs not yet recorded, oldest first, the
    triggering one included."""
    runs = {}
    for kind in EVENTS:
        listed = client(f"actions/workflows/validation.yml/runs?event={kind}&branch=master&per_page={RECENT}")
        runs.update({int(run["id"]): run for run in listed["workflow_runs"] if trusted(run)})
    attempts = {}
    for run in runs.values():
        for number in range(1, int(run["run_attempt"]) + 1):
            # The listed run is its latest attempt; only earlier attempts need their own request.
            attempts[(int(run["id"]), number)] = run if number == int(run["run_attempt"]) else None
    attempts.setdefault((int(event["id"]), int(event["run_attempt"])), None)
    found, errors = [], []
    for (run_id, number), listed in attempts.items():
        if f"{run_id}:{number}" in known:
            continue
        try:
            attempt = listed or client(f"actions/runs/{run_id}/attempts/{number}")
        except (subprocess.SubprocessError, RuntimeError, ValueError) as error:
            errors.append(f"{run_id}:{number}: {error}")
            continue
        if trusted(attempt) and attempt.get("status") == "completed":
            found.append(attempt)
    return sorted(found, key=lambda attempt: (attempt["created_at"], attempt["id"], attempt["run_attempt"])), errors


def already_commented(issue, attempt, client):
    marker = RUN_MARKER.format(f"{attempt['id']}:{attempt['run_attempt']}")
    pages = client(f"issues/{int(issue['number'])}/comments?since={attempt['created_at']}&per_page=100",
                   paginate=True)
    return any((item.get("body") or "").startswith(marker) and (item.get("user") or {}).get("login") == BOT
               for page in pages for item in page)


def record(client=api, environment=None, read_log=job_log, now=None):
    environment = os.environ if environment is None else environment
    if (environment.get("GITHUB_REPOSITORY") != REPOSITORY
            or environment.get("GITHUB_REF") != "refs/heads/master"
            or environment.get("GITHUB_EVENT_NAME") != "workflow_run"):
        raise ValueError("The flaky ledger requires a trusted master workflow_run event")
    event = json.loads(Path(environment["GITHUB_EVENT_PATH"]).read_text())["workflow_run"]
    if not trusted(event):
        raise ValueError("Only scheduled or push master Validation runs are recorded")
    now = now or datetime.now(timezone.utc)
    issue = find_issue(client)
    state = read_state(issue) if issue else {"runs": [], "entries": []}
    _ANNOTATIONS.clear()
    attempts, errors = recent_attempts(event, client, set(state["runs"]))
    recorded, cache = [], {}
    for attempt in attempts:
        key = f"{attempt['id']}:{attempt['run_attempt']}"
        # Older failures would never reach the table; skipping them keeps the first run quiet.
        if attempt.get("conclusion") == "success" or attempt["created_at"] < _stamp(now - timedelta(days=WINDOW_DAYS)):
            continue
        try:
            pages = client(f"actions/runs/{int(attempt['id'])}/attempts/{int(attempt['run_attempt'])}"
                           "/jobs?per_page=100", paginate=True)
            jobs = [job for page in pages for job in page["jobs"]]
            failed = failed_jobs(jobs, client)
            entries = entries_for(attempt, failed, client, read_log, cache) if failed else []
            if not entries and attempt.get("conclusion") in FAILED:
                entries = [{"run": attempt["id"], "attempt": attempt["run_attempt"], "job": "Validation",
                            "job_id": jobs[0]["id"] if jobs else 0, "sha": attempt["head_sha"][:12],
                            "at": attempt["created_at"], "pr": None, "on_pr": "no pull request", "seed": None,
                            "kind": "step", "name": "Validation: failed without a failed job", "detail": ""}]
            if entries:
                if issue is None:
                    issue = client("issues", "POST", {"title": TITLE, "body": body(state, now)})
                # The comment goes first: if it fails, the attempt stays unrecorded and is retried;
                # if the journal write fails after it, the marker stops a second comment.
                if not already_commented(issue, attempt, client):
                    client(f"issues/{int(issue['number'])}/comments", "POST", {"body": comment(attempt, entries)})
                recorded += entries
        except (subprocess.SubprocessError, RuntimeError, KeyError, ValueError) as error:
            # One attempt that keeps failing must not block the ones after it; it is retried next time.
            errors.append(f"{key}: {error}")
            continue
        state["runs"].append(key)
        # An attempt whose key was pruned can be seen again: never count its failures twice.
        seen = {(entry["run"], entry["attempt"]) for entry in state["entries"]}
        state["entries"] += [{k: v for k, v in entry.items() if k != "detail"} for entry in entries
                             if (entry["run"], entry["attempt"]) not in seen]
    if issue is None:
        if errors:
            raise RuntimeError("Some attempts could not be recorded:\n" + "\n".join(errors))
        return recorded
    cutoff = _stamp(now - timedelta(days=KEEP_DAYS))
    state = {"runs": state["runs"][-KEEP_RUNS:],
             "entries": [entry for entry in state["entries"] if entry["at"] >= cutoff][-KEEP_ENTRIES:]}
    text = body(state, now)
    while len(text) > MAX_BODY and state["entries"]:
        state["entries"] = state["entries"][1:]
        text = body(state, now)
    # Rewritten after green runs too, so failures age out of the 30-day table.
    if text != issue.get("body"):
        client(f"issues/{int(issue['number'])}", "PATCH", {"title": TITLE, "body": text})
    if errors:
        raise RuntimeError("Some attempts could not be recorded:\n" + "\n".join(errors))
    return recorded


if __name__ == "__main__":
    record()
