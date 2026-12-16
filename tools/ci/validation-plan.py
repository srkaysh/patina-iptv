#!/usr/bin/env python3
"""Select PR validation conservatively; full tiers validate the exact checked-out SHA.

The aggregate consumes this same plan and every reusable job's result. Missing,
failed, or canceled selected jobs fail closed; only deliberate skips are accepted.
"""
import argparse
import fnmatch
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import time
import tomllib
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
LANES = ("host", "windows", "android", "packages", "windows-package", "coverage", "fuzz", "smoke", "stress", "ios", "credentials")
# Selected lanes that run for visibility and post gate warnings without
# blocking merges or releases; missing, skipped, or unselected failures still fail closed.
ADVISORY_LANES = ("coverage", "fuzz", "stress")
HOST_VERIFICATIONS = {"credentials": "credentials-verified", "ios": "ios-verified"}
MACOS_APP_VERIFIED = "macos-app-verified"
BUILD = ("Cargo.toml", "Cargo.lock", "crates/**/Cargo.toml", "rust-toolchain.toml", "nsh.rev", ".cargo/**", "vendor/nsh-tv/**")
CI = (".github/workflows/**", ".github/actions/**", "tools/ci/validation-plan.py", "tools/ci/check-plan.py",
      "tools/ci/pins.py", "tools/ci/apt-install.sh", "tools/ci/linux-packages.txt", "tools/ci/locked-build-env.sh",
      "tools/ci/locked-cargo.py", "tools/check.sh",
      "tools/ci/build-inventory.py", "tools/ci/build-provenance.py", "tools/ci/release-plan.py", "tools/ci/signing-config.py",
      "tools/ci/signing-policy.json", "tools/ci/publish-release.py", "tools/ci/native-candidates.json", "tools/ci/native_candidates.py", "tools/ci/run-xvfb.py")
# Called leaf workflows have their own coverage. Other called/shared workflows
# exercise every PR lane; workflows outside the call graph receive helper checks.
LANE_WORKFLOWS = {
    ".github/workflows/ci.yml": "host",
    ".github/workflows/android-smoke.yml": "smoke",
    ".github/workflows/coverage.yml": "coverage",
    ".github/workflows/fuzz.yml": "fuzz",
    ".github/workflows/import-stress.yml": "stress",
    ".github/workflows/ios.yml": "ios",
    ".github/workflows/credentials.yml": "credentials",
    ".github/workflows/windows.yml": "windows",
    ".github/workflows/windows-package-check.yml": "windows-package",
    ".github/workflows/package-check.yml": "packages",
}
PYATV_NOTICE = "crates/iptv-cast/NOTICE-pyatv.md"
ADVISORIES = ("Cargo.lock", "tools/ci/package.Cargo.lock", "deny.toml")
NOTICES = ("about.toml", "deny.toml", "LICENSE", PYATV_NOTICE, "tools/ci/notices.hbs", "tools/ci/component-inventory.py",
           "tools/ci/crypto-native-notices.py", "tools/ci/check-notices.py", "tools/ci/notices.sh",
           "tools/ci/check-package-lock.py", "tools/ci/audit-runners.sh")
ANDROID_PACKAGE = (*NOTICES, *BUILD, "tools/ci/package.Cargo.lock", "tools/ci/nsh-release.json", "tools/ci/nsh-release.py", "hosts/android/**", "crates/iptv-app/build.rs", "crates/iptv-app/nsh.json",
                   "crates/iptv-app/icon.png", "crates/iptv-app/fonts/**", "about.toml", "LICENSE",
                   "tools/sync-host.sh", "tools/ci/android-ndk-env.sh", "tools/ci/check-android*",
                   "tools/ci/sign-android.sh", "tools/ci/prepare-android.sh", "tools/ci/package-android.sh",
                   "tools/ci/merge-android-native.py", "tools/ci/sbom.py",
                   "tools/mpv-runtime/**", "tools/mpv-runtime-unix/**", "crates/iptv-player-mpv/fixtures/**")
LINUX_PACKAGE = ("tools/ci/*linux*.sh", "tools/ci/*linux*.py", "tools/ci/Dockerfile.*-smoke", "hosts/linux/**",
                 "tools/ci/enable-deb-src.sh", "tools/ci/apt-mirrors.sh", "tools/ci/smoke-images.py",
                 "crates/iptv-app/icon-linux.png")
MACOS_PACKAGE = ("tools/package-macos.sh", "tools/bundle-macos.py", "tools/ci/*macos*.sh", "tools/ci/*macos*.py", "hosts/macos/**")
# General Rust build inputs already select native compilation on PRs.
# Run desktop installers for inputs specific to their packaging or shipped resources.
PACKAGES = (*NOTICES, *LINUX_PACKAGE, *MACOS_PACKAGE, "nsh.rev", "crates/iptv-app/build.rs", "crates/iptv-app/nsh.json",
            "crates/iptv-app/icon.png", "crates/iptv-app/fonts/**",
            "tools/ci/native-sources.py", "tools/ci/smoke-desktop.py", "tools/ci/nsh-tool-key.py",
            "tools/ci/nsh-release.json", "tools/ci/nsh-release.py",
            "tools/ci/native_candidates.py", "tools/ci/setup-linux-packaging.sh",
            "tools/ci/unpack-signing-input.py", "tools/ci/version.py", "tools/mpv-runtime/**", "tools/mpv-runtime-unix/**")
WINDOWS_RESOURCES = ("crates/iptv-app/windows.rc", "crates/iptv-app/icon.ico")
WINDOWS_PACKAGE = (*NOTICES, *WINDOWS_RESOURCES, "crates/iptv-app/build.rs", "hosts/windows/**", "tools/package-windows.ps1", "tools/build-windows.ps1",
                    "tools/fetch-mpv-windows.ps1", "tools/ci/*windows*.ps1", "tools/ci/*windows*.py",
                    "tools/ci/windows-notices.py", "tools/ci/windows-installer.iss", "tools/ci/setup-inno.ps1",
                    "tools/ci/version.py", "tools/mpv-runtime/**", "crates/iptv-app/icon.png", "crates/iptv-app/fonts/**")
SMOKE = (*BUILD, "tools/ci/package.Cargo.lock", "tools/ci/nsh-release.json", "tools/ci/nsh-release.py", "hosts/android/**", "crates/iptv-app/**", "crates/iptv-runtime/**",
         "crates/iptv-presentation/**",
         "crates/iptv-player-mpv/**", "crates/iptv-cast/**", "crates/iptv-net/**", "crates/iptv-nav/**", "tools/sync-host.sh",
         "tools/ci/android/**", "tools/ci/android-smoke.sh", "tools/ci/disposable-avd.py", "tools/ci/*hls-fixtures.py",
         "tools/ci/android-ndk-env.sh", "tools/make-*fixtures*", "tools/mock-server.py", "tools/mpv-runtime/**")
# Include the parsers, schedules, and models exercised by the allocation fixtures.
STRESS_CRATES = ("iptv-store-sqlite", "iptv-sqlcipher-init", "iptv-import", "iptv-epg",
                 "iptv-providers", "iptv-guide", "iptv-core", "iptv-library", "iptv-settings")
STRESS = (*BUILD, *(f"crates/{crate}/**" for crate in STRESS_CRATES), "tools/ci/import-stress.sh")
HOST_INPUTS = ("docs/platform-support.md", "tools/ci/lint.sh", "tools/ci/check-line-length.sh")
OTHER_HOSTS = ("hosts/android/**", "hosts/ios/**", "hosts/linux/**", "hosts/windows/**",
               "hosts/tizen/**", "hosts/tizen-nsh/**", "tools/bootstrap.ps1")
HELPER_INPUTS = ("docs/development.md", "README.md")
IOS = (*BUILD, "crates/**/*.rs", "crates/iptv-app/nsh.json", "tools/fetch-mpvkit.sh", "tools/ci/check-ios.sh",
       "tools/check-ios-simulator-entitlements.sh", "tools/apple-airplay-probe/**",
       "crates/iptv-app/src/host/native/apple_airplay.m",
       "tools/mpv-runtime-ios/**", "hosts/ios/**")
CREDENTIALS = (*BUILD, "crates/iptv-app/src/host/native/credential_key*", "crates/iptv-app/src/host/native/credential_key/**",
               "crates/iptv-app/src/wiring/runtime_owner.rs",
               "crates/iptv-app/src/host/native.rs",
               "crates/iptv-app/src/host/native/casting.rs",
               "crates/iptv-app/src/host/native/casting/airplay.rs",
               "crates/iptv-store-sqlite/**", "crates/iptv-sqlcipher-init/**",
               "tools/ci/isolated-credentials.py")
# Inputs of the macOS-only application paths (menus, windows, AirPlay, the
# player and the NSH shell). A ready PR touching them runs the macOS app harness,
# not only master; Linux runs it for every Rust change already.
MACOS_APP = (*BUILD, "crates/iptv-app/**", "crates/iptv-player-mpv/**", "crates/iptv-cast/**", "crates/iptv-runtime/**")
DOCS = ("docs/**", ".gitignore", ".editorconfig")
SHIPPED_MARKDOWN = ("tools/mpv-runtime*/**", "crates/iptv-app/fonts/**", "vendor/**", PYATV_NOTICE, *HOST_INPUTS)
METADATA = (".github/ISSUE_TEMPLATE/**", ".github/pull_request_template.md", ".github/CODEOWNERS", ".github/dependabot.yml")
# CI inputs whose consumers are known, and the lanes that execute them. Any
# other CI input changes how every PR lane runs and selects all of them.
# The planner runs in this PR's own plan job and its tests in helpers;
# check-plan.py runs the PR's Cargo checks on the host and Windows lanes.
SCOPED_CI = {
    "tools/ci/validation-plan.py": (),
    "tools/ci/check-plan.py": ("host", "windows"),
}
# Every file a workspace version bump rewrites (docs/release.md).
VERSION_FILES = ("Cargo.toml", "Cargo.lock", "crates/iptv-app/nsh.json", "fuzz/Cargo.lock",
                 "experiments/meow-rs/Cargo.lock",
                 "hosts/tizen-nsh/Cargo.toml", "hosts/tizen-nsh/Cargo.lock", "tools/ci/package.Cargo.lock")
COVERAGE_FLOORS = "tools/ci/coverage-floors.toml"
# Rust compiled only into tests: integration test directories and #[cfg(test)]
# module files (test-validation-plan.py checks each one's declaration).
TEST_ONLY = re.compile(r"crates/[^/]+/tests/.*|crates/.*/(?:tests|[^/]*_tests)\.rs")


def matches(paths, patterns):
    return any(fnmatch.fnmatchcase(path, pattern) for path in paths for pattern in patterns)


def test_only(path):
    return TEST_ONLY.fullmatch(path) is not None


def documentation(path):
    # Test the suffix explicitly: fnmatch's * also crosses directory boundaries.
    if matches([path], SHIPPED_MARKDOWN):
        return False
    return matches([path], DOCS) or path.lower().endswith(".md")


def validation_workflows(root=ROOT):
    """Follow local reusable calls without a YAML dependency in the plan job.

    Accept the repository's block-style job `uses` syntax, including quotes.
    If a local reference uses an unfamiliar form or a called file is missing,
    return unknown so workflow changes keep broad validation rather than skip it.
    """
    pending = [".github/workflows/validation.yml"]
    called = set()
    while pending:
        path = pending.pop()
        if path in called:
            continue
        called.add(path)
        try:
            text = (root / path).read_text()
        except (OSError, UnicodeError):
            return None
        seen_jobs = in_jobs = in_job = in_property = False
        for line in text.splitlines():
            stripped = line.lstrip()
            if not stripped or stripped.startswith("#"):
                continue
            indent = len(line) - len(stripped)
            if indent == 0:
                in_jobs = in_job = in_property = False
                if re.match(r"jobs\s*:", line):
                    if re.fullmatch(r"jobs:\s*(?:#.*)?", line) is None:
                        return None
                    seen_jobs = in_jobs = True
            elif in_jobs:
                # This deliberately supports one block style, rather than
                # guessing how YAML aliases, flow maps or shifted indentation
                # resolve. Unknown structure must preserve broad validation.
                if indent == 2:
                    if re.fullmatch(r"  [\w.-]+:\s*(?:#.*)?", line) is None:
                        return None
                    in_job, in_property = True, False
                elif indent < 4 or not in_job:
                    return None
                elif indent == 4:
                    if re.match(r"    [\w.-]+:(?:\s|$)", line) is None:
                        return None
                    in_property = True
                elif not in_property:
                    return None
            # Quoted/explicit keys can hide `uses`, including through YAML
            # escape sequences. The lightweight parser does not decode them.
            if re.match(r"\s*(?:- )?['\"].*['\"]\s*:|\s*\?(?:\s|$)|\s*<<\s*:", line):
                return None
            if re.search(r"\buses\s*:", line):
                # Escaped scalars, YAML aliases/tags, dynamic expressions, and
                # flow-style jobs cannot prove a local workflow is unrelated.
                if re.fullmatch(r"\s*(?:- )?uses: (?:['\"][\w./@-]+['\"]|[\w./@-]+)\s*(?:#.*)?", line) is None:
                    return None
            if ".github/workflows/" not in line:
                continue
            match = re.fullmatch(r"    uses: ['\"]?(\./\.github/workflows/[\w.-]+\.ya?ml)['\"]?\s*(?:#.*)?", line)
            if match is None:
                return None
            pending.append(match[1][2:])
        if not seen_jobs:
            return None
    return called


def fuzz_targets(paths, full=False, root=ROOT):
    names = sorted(target["name"] for target in tomllib.loads((root / "fuzz/Cargo.toml").read_text())["bin"])
    # The caller passes full=True for any CI input that is not scoped (SCOPED_CI).
    if full or matches(paths, (*BUILD, "fuzz/Cargo.toml", "fuzz/Cargo.lock", "tools/ci/fuzz*",
                              "tools/ci/run-fuzz.py", "tools/ci/locked-cargo.py",
                              "crates/iptv-core/**", "crates/iptv-settings/**")):
        return names
    selected = set()
    for path in paths:
        if path.startswith("fuzz/"):
            # Unknown/new shared fuzz inputs must not silently miss a target.
            target = next((name for name in names if f"/{name}/" in path or path.endswith(f"/{name}.rs")), None)
            selected.update([target] if target else names)
        elif path.startswith("crates/iptv-providers/"):
            if "/src/m3u" in path:
                selected.update(("m3u", "catchup", "gzip"))
            elif "/src/xtream" in path:
                selected.add("xtream")
            elif "/src/stalker" in path:
                selected.add("stalker")
            else:
                selected.update(names)
        elif path.startswith("crates/iptv-epg/"):
            selected.update(("xmltv", "gzip"))
        elif path.startswith("crates/iptv-import/"):
            selected.update(("backup_manifest", "gzip"))
        elif path.startswith("crates/iptv-net/"):
            selected.update(("dash", "hls"))
    if selected - set(names):
        raise ValueError("fuzz target dependency map is stale")
    return sorted(selected)


WORKFLOW = ".github/workflows/validation.yml"
# Lanes whose ready-PR run executes exactly the checks the release tier runs. A
# master push whose tree a passing ready PR run already tested can take these
# results from that run (VALIDATION_REUSE_PR_RESULTS). Every other lane always
# runs on master: the full macOS and Windows suites (PRs run their native tier),
# fuzz over every target, iOS, helpers, and the SHA-bound candidate packages and
# seal. Linux PRs skip only the allocation modules, which the stress lane runs.
REUSABLE = {
    "host-linux": "host / host-tests (ubuntu-24.04, *",
    "coverage": "coverage / *",
    "smoke": "smoke / *",
    "stress": "stress / *",
    "credentials": "credentials / *",
}
REUSE_REQUIRED_JOBS = {
    "host-linux": ("host / host-tests (ubuntu-24.04, core)", "host / host-tests (ubuntu-24.04, app)"),
    "coverage": ("coverage / coverage",),
    "smoke": ("smoke / build", "smoke / streams", "smoke / smoke (tablet, *", "smoke / smoke (tv, *"),
    "stress": ("stress / memory",),
    "credentials": ("credentials / isolated-broker",),
}
LINUX_CORE_JOB = "host / host-tests (ubuntu-24.04, core)"
CREDENTIALS_ON_HOST_STEP = "Verify production key creation and reopen with disposable credentials"
REUSE_FIELDS = {"run_id", "attempt", "head_sha", "tree", "lanes"}
RECENT_PR_RUNS = 50
# One pull request's runs of every conclusion, newest first.
BRANCH_PR_RUNS = 100


# Heavy lanes a draft pull request defers until it is marked ready for review
# (`windows` is the Windows native tier: core and application tests).
# `macos_app` is the macOS application harness inside the macOS host checks.
DRAFT_DEFERRED = ("windows", "packages", "windows-package", "smoke", "macos_app")
DRAFT_OPTIONAL = ("macos_host", "ios", "fuzz")
DRAFT_MESSAGE = "Validation deferred for draft pull request. Mark it ready for review to complete the gate."


def select(paths, tier="pr", root=ROOT, candidate_build=False, draft=False, reuse=None, incremental=None,
           draft_reuse=None, version_only=False, master=None, defer_repeated=True):
    if tier not in ("pr", "full", "release"):
        raise ValueError(f"unknown validation tier: {tier}")
    if type(version_only) is not bool or (version_only and (tier != "pr" or incremental is not None or not all(
            path in VERSION_FILES or path == COVERAGE_FLOORS or documentation(path) for path in paths))):
        raise ValueError("a version-only plan selects from version files of a whole pull request")
    if master is not None:
        master_record(master)
        if tier != "pr" or draft is not False or version_only or any(
                option is not None for option in (reuse, incremental, draft_reuse)):
            raise ValueError("a scoped master plan is a plain pull request tier plan")
        if sorted(set(paths)) != ([] if master["pr_run"] else master["paths"]):
            raise ValueError("a scoped master plan must select from its recorded paths")
    if incremental is not None:
        if tier != "pr":
            raise ValueError("only pull request validation can plan from an earlier ready run")
        if sorted(set(incremental_record(incremental)["paths"])) != sorted(set(paths)):
            raise ValueError("an incremental plan must select from its recorded paths")
    if reuse is not None and (tier != "release" or candidate_build is not True):
        raise ValueError("only a master candidate can reuse pull request results")
    reused = reused_lanes(reuse) if reuse is not None else []
    if draft_reuse is not None and (tier != "pr" or draft is not False):
        raise ValueError("only a ready pull request run can reuse its draft run's results")
    draft_covered_lanes = draft_reuse_record(draft_reuse)["lanes"] if draft_reuse is not None else []
    if type(draft) is not bool or (draft and tier != "pr"):
        raise ValueError("only pull request validation can be a draft")
    if type(candidate_build) is not bool or (candidate_build and tier != "release"):
        raise ValueError("unsigned candidate builds require the release validation tier")
    full = tier != "pr"
    called = validation_workflows(root)
    unrelated = {path for path in paths if path.startswith(".github/workflows/")
                 and called is not None and path not in called}
    lane_workflows = set(LANE_WORKFLOWS) & called if called is not None else set()
    requested = {LANE_WORKFLOWS[path] for path in paths if path in lane_workflows}
    # Remove prose before lane patterns: hosts/** and crates/** also match README.md.
    inputs = [path for path in paths if path not in lane_workflows and path not in unrelated
              and not documentation(path)]
    # A CI input with known consumers exercises only their lanes.
    ci = matches([path for path in inputs if path not in SCOPED_CI], CI)
    requested |= {lane for path in inputs for lane in SCOPED_CI.get(path, ())}
    # Test-only Rust never reaches Android, iOS, the smoke APK or fuzz targets.
    production = [path for path in inputs if not test_only(path)]
    rust = matches(inputs, (*BUILD, "crates/**/*.rs"))
    native_rust = matches(production, (*BUILD, "crates/**/*.rs"))
    # Unknown code/build inputs still receive host validation. A documentation
    # change alone never installs GTK, Rust targets, media runtimes, or Android.
    helper_paths = (*METADATA, "tools/ci/**", "tools/mpv-runtime*/**", "tools/*windows*.ps1", "tools/bootstrap.ps1",
                    "tools/sync-host.sh", "tools/package-*", "tools/bundle-*.py", "tools/mock-server.py", "tools/make-*fixtures*")
    host = (full or ci or "host" in requested or matches(inputs, HOST_INPUTS)
            or any(not documentation(path) and not matches([path], helper_paths) for path in inputs))
    common_package = full or ci or "packages" in requested or any(
        matches([path], PACKAGES) and not matches([path], (*LINUX_PACKAGE, *MACOS_PACKAGE)) for path in inputs)
    platforms = [entry for entry, selected in (
        ({"platform": "linux", "os": "ubuntu-24.04"}, common_package or matches(inputs, LINUX_PACKAGE)),
        ({"platform": "macos", "os": "macos-15"}, common_package or matches(inputs, MACOS_PACKAGE)),
    ) if selected]
    android_package_inputs = full or ci or matches(inputs, ANDROID_PACKAGE)
    result = {
        "tier": tier,
        "candidate_build": candidate_build,
        "advisories": full or master is not None or matches(inputs, ADVISORIES),
        "ios": full or ci or "ios" in requested or matches(production, IOS),
        "credentials": full or ci or "credentials" in requested or matches(inputs, CREDENTIALS),
        "host": host,
        "helpers_full": full or matches(paths, (*HOST_INPUTS, *HELPER_INPUTS, *METADATA)) or any(not documentation(path) for path in paths),
        "actionlint": full or matches(paths, (".github/workflows/**", ".github/actions/**")),
        "windows": (full or ci or rust or "windows" in requested
                    or matches(inputs, (*WINDOWS_RESOURCES, "hosts/windows/**", "tools/*windows*.ps1", "tools/bootstrap.ps1"))),
        "android": full or ci or native_rust or android_package_inputs,
        "android_package": False,
        "packages": bool(platforms),
        "package_matrix": {"include": platforms},
        "windows-package": full or ci or "windows-package" in requested or matches(inputs, WINDOWS_PACKAGE),
        # Nightly and release validation measure coverage with instrumented tests.
        "coverage": full,
        "fuzz": fuzz_targets(production, full or ci or "fuzz" in requested, root),
        "smoke": full or ci or "smoke" in requested or matches(production, SMOKE),
        "stress": full or ci or "stress" in requested or matches(inputs, STRESS),
    }
    macos_host = host and (full or "host" in requested or any(
        not documentation(path) and not matches([path], OTHER_HOSTS) for path in inputs))
    # Full tiers already run every macOS harness in their full host suite.
    result["macos_app"] = tier == "pr" and macos_host and (ci or "host" in requested or matches(inputs, MACOS_APP))
    if version_only:
        # Only workspace version strings changed (version_bump_only). Linux builds
        # and tests the bumped tree and helpers check every version consumer;
        # the merge to master builds and fully validates the release candidate.
        macos_host = result["macos_app"] = False
        result.update({lane: False for lane in LANES if lane != "host"}, fuzz=[], package_matrix={"include": []},
                      host=True, helpers_full=True)
        result["version_only"] = True
    if master is not None:
        result["master"] = master
    if tier == "release":
        # The release pipeline builds and validates the shipping packages once,
        # in clean jobs. Avoid constructing throwaway installers first.
        result["package_matrix"] = {"include": []}
        for lane in ("android", "android_package", "packages", "windows-package"):
            result[lane] = False
    # A draft gets fast feedback; its deferred lanes run once it is marked
    # ready. The gate fails a draft run, so its result never stands in for them.
    result["draft"] = draft
    result["deferred"] = [lane for lane in DRAFT_DEFERRED if result[lane]] if draft else []
    if draft:
        # A ready run needs the whole macOS job when it adds the app harness.
        # Keep the reusable host job for other changes and keep an explicitly
        # selected standalone iOS workflow even when deferring its usual host.
        if defer_repeated and result["macos_app"]:
            macos_host = False
            result["deferred"].append("macos_host")
            if result["ios"] and "ios" not in requested:
                result["ios"] = False
                result["deferred"].append("ios")
        # The jobs API does not identify which fuzz targets passed.
        if defer_repeated and result["fuzz"]:
            result["fuzz"] = []
            result["deferred"].append("fuzz")
        result["package_matrix"] = {"include": []}
        for lane in DRAFT_DEFERRED:
            result[lane] = False
    macos_package = any(entry["platform"] == "macos" for entry in result["package_matrix"]["include"])
    # The nightly full tier saves a macOS runner by running its host suite after
    # the package build. A PR waits for whatever ends last, and that serial job
    # did (#334), so a PR runs the two on parallel macOS runners.
    result["macos_host"] = ("packages" if macos_package and tier == "full" else "host") if macos_host else "skip"
    if incremental is not None:
        result["incremental"] = incremental
    if reuse is not None:
        # The macOS host suite still runs; Linux host parts are skipped by the host
        # workflow, and the standalone credentials job runs unless it was reused.
        result["reused"] = reuse
        for lane in reused:
            if lane in LANES:
                result[lane] = False
    if draft_covered_lanes:
        # Only lanes this plan still needs; the macOS application harness the draft
        # deferred runs inside the macOS host job, so that job runs again with it.
        applied = [lane for lane in draft_covered_lanes if (
            result["host"] if lane == "host-linux"
            else result["macos_host"] != "skip" and not result["macos_app"] if lane == "macos-host"
            else result[lane])]
        if applied:
            result["draft_reused"] = {**draft_reuse, "lanes": applied}
            reused = applied
            for lane in applied:
                if lane in LANES:
                    result[lane] = False
            if "macos-host" in applied:
                result["macos_host"] = "skip"
            if "host-linux" in applied and result["macos_host"] == "skip":
                result["host"] = False
    for lane in HOST_VERIFICATIONS:
        # A PR editing the standalone workflow must exercise that entry point.
        has_host = (result["macos_host"] != "skip" if lane == "ios"
                    else result["host"] and "host-linux" not in reused)
        result[f"{lane}_on_host"] = result[lane] and has_host and (tier != "pr" or lane not in requested)
    return result


def reused_lanes(reuse):
    """Validate the shape of a reuse record and return its lanes, in plan order."""
    lanes = reuse.get("lanes") if isinstance(reuse, dict) else None
    if (not isinstance(reuse, dict) or set(reuse) != REUSE_FIELDS
            or type(reuse["run_id"]) is not int or reuse["run_id"] < 1
            or type(reuse["attempt"]) is not int or reuse["attempt"] < 1
            or not all(isinstance(reuse[name], str) and re.fullmatch(r"[0-9a-f]{40}", reuse[name])
                       for name in ("head_sha", "tree"))
            or not isinstance(lanes, list) or not lanes or lanes != [lane for lane in REUSABLE if lane in lanes]):
        raise ValueError("invalid reused pull request evidence")
    return lanes


def covered(lane, jobs):
    """Whether these jobs of one run attempt executed and passed this lane."""
    matching = [job for job in jobs if fnmatch.fnmatchcase(job.get("name", ""), REUSABLE[lane])]
    if lane == "credentials" and not matching:
        # Collocated on the Linux core part when host checks also ran.
        core = [job for job in jobs if job.get("name") == LINUX_CORE_JOB]
        steps = [step.get("conclusion") for job in core for step in job.get("steps") or []
                 if step.get("name") == CREDENTIALS_ON_HOST_STEP]
        return len(core) == 1 and core[0].get("conclusion") == "success" and steps == ["success"]
    return (bool(matching) and all(job.get("conclusion") == "success" for job in matching)
            and all(any(fnmatch.fnmatchcase(job["name"], name) for job in matching)
                    for name in REUSE_REQUIRED_JOBS[lane]))


def api(path, paginate=False):
    command = ["gh", "api", *(["--paginate", "--slurp"] if paginate else []), path]
    return json.loads(subprocess.check_output(command, text=True, timeout=60))


def run_jobs(repository, run_id, attempt, client):
    pages = client(f"repos/{repository}/actions/runs/{int(run_id)}/attempts/{int(attempt)}/jobs?per_page=100",
                   paginate=True)
    jobs = [job for page in pages for job in page["jobs"]]
    if not jobs:
        raise ValueError(f"run {run_id} attempt {attempt} lists no jobs")
    return jobs


def tested_tree_run(run_id, attempt, repository, sha, client):
    """(run, jobs) of one passing ready PR run attempt that tested commit `sha`'s tree, or None.

    The PR run tested its merge with the base of that time. When the pushed
    commit's parent is an ancestor of the PR head, every earlier master tip is
    too, so that merge's tree was the head's tree; the pushed tree must equal it.
    A passing aggregate also proves the run was not a draft: drafts fail it.
    """
    commit = client(f"repos/{repository}/git/commits/{sha}")
    tree, parents = commit["tree"]["sha"], [parent["sha"] for parent in commit["parents"]]
    run = client(f"repos/{repository}/actions/runs/{int(run_id)}/attempts/{int(attempt)}")
    head = run.get("head_commit") or {}
    if not (parents and run.get("id") == run_id and run.get("run_attempt") == attempt
            and run.get("event") == "pull_request" and run.get("path", "").partition("@")[0] == WORKFLOW
            and (run.get("repository") or {}).get("full_name") == repository
            and (run.get("head_repository") or {}).get("full_name") == repository
            and run.get("status") == "completed" and run.get("conclusion") == "success"
            and re.fullmatch(r"[0-9a-f]{40}", run.get("head_sha") or "")
            and head.get("id") == run["head_sha"] and head.get("tree_id") == tree):
        return None
    comparison = client(f"repos/{repository}/compare/{parents[0]}...{run['head_sha']}?per_page=1")
    if comparison.get("behind_by") != 0 or comparison.get("status") not in ("ahead", "identical"):
        return None
    jobs = run_jobs(repository, run_id, attempt, client)
    conclusions = {}
    for job in jobs:
        conclusions.setdefault(job.get("name"), []).append(job.get("conclusion"))
    if any(conclusions.get(name) != ["success"] for name in ("plan", "helpers", "validation")) or macos_waived(jobs):
        return None
    return run, jobs


def reuse_record(run_id, attempt, repository, sha, client):
    """The lanes one PR run attempt proves for master commit `sha`, or None (see tested_tree_run)."""
    tested = tested_tree_run(run_id, attempt, repository, sha, client)
    if tested is None:
        return None
    run, jobs = tested
    lanes = [lane for lane in REUSABLE if covered(lane, jobs)]
    if not lanes:
        return None
    return {"run_id": run_id, "attempt": attempt, "head_sha": run["head_sha"], "tree": run["head_commit"]["tree_id"],
            "lanes": lanes}


def tree_runs(sha, repository, client):
    """Successful PR runs listed for this commit's tree, newest first."""
    tree = client(f"repos/{repository}/git/commits/{sha}")["tree"]["sha"]
    runs = client(f"repos/{repository}/actions/workflows/validation.yml/runs"
                  f"?event=pull_request&status=success&per_page={RECENT_PR_RUNS}")["workflow_runs"]
    runs = [run for run in runs if (run.get("head_commit") or {}).get("tree_id") == tree]
    return sorted(runs, key=lambda run: (run["created_at"], run["id"]), reverse=True)


def find_reuse(sha, repository, client=api):
    """The newest ready PR run attempt that passed on this commit's tree, or None."""
    for run in tree_runs(sha, repository, client):
        if record := reuse_record(run["id"], run["run_attempt"], repository, sha, client):
            return record
    return None


def verify_reuse(reuse, repository, sha, client=api):
    """Re-qualify a recorded reuse against GitHub before trusting it."""
    lanes = reused_lanes(reuse)
    record = reuse_record(reuse["run_id"], reuse["attempt"], repository, sha, client)
    if (record is None or record["head_sha"] != reuse["head_sha"] or record["tree"] != reuse["tree"]
            or not set(lanes) <= set(record["lanes"])):
        raise ValueError(f"reused pull request run {reuse['run_id']} no longer qualifies for {sha}")
    return reuse


RUNNER_UNAVAILABLE = "The job was not acquired by Runner of type hosted even after multiple attempts"
GATE_PROXIES = {"validation", "seal-candidate", "android", "test (ubuntu-24.04)", "test (macos-15)"}


def is_macos_job(job):
    labels = job.get("labels") or ()
    if any(isinstance(label, str) and label.lower().startswith("macos") for label in labels):
        return True
    name = (job.get("name") or "").lower()
    return "macos" in name or name.startswith("ios /")


def check_run_annotations(repository, check_run_url, client=api):
    check_id = int(check_run_url.rsplit("/", 1)[1])
    pages = client(f"repos/{repository}/check-runs/{check_id}/annotations?per_page=100", paginate=True)
    return [annotation for page in pages for annotation in page]


def unacquired_macos_jobs(repository, run_id, attempt, client=api):
    """Job names when every unsuccessful completed job in the attempt is an unacquired macOS runner."""
    jobs = run_jobs(repository, run_id, attempt, client)
    primary = [job for job in jobs if job.get("name") not in GATE_PROXIES
               and job.get("status", "completed") == "completed"]
    unsuccessful = [job for job in primary if job.get("conclusion") not in ("success", "skipped")]
    if not unsuccessful:
        return []
    names = []
    for job in unsuccessful:
        if not is_macos_job(job) or job.get("conclusion") != "cancelled" or job.get("steps") != []:
            return []
        check_run_url = job.get("check_run_url")
        if not isinstance(check_run_url, str) or "/" not in check_run_url:
            return []
        annotations = check_run_annotations(repository, check_run_url, client)
        failures = [a.get("message") for a in annotations if a.get("annotation_level") == "failure"]
        if failures != [RUNNER_UNAVAILABLE]:
            return []
        names.append(job["name"])
    return names


def lookup_unacquired_macos_jobs(environment, client=api):
    if not all(environment.get(name) for name in ("GH_TOKEN", "GITHUB_REPOSITORY", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT")):
        return []
    try:
        return unacquired_macos_jobs(
            environment["GITHUB_REPOSITORY"],
            int(environment["GITHUB_RUN_ID"]),
            int(environment["GITHUB_RUN_ATTEMPT"]),
            client,
        )
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        return []


def diagnose_gate_failure(errors, environment, client=api):
    if not errors:
        return errors
    unacquired = lookup_unacquired_macos_jobs(environment, client)
    if not unacquired:
        return errors
    return [f"macOS runner not acquired: re-run ({', '.join(unacquired)})", *errors]


# Errors the macOS host job (`host / host-tests (macos-15)`) alone causes when it never starts.
MACOS_HOST_JOB_NAME = "host / host-tests (macos-15)"
MACOS_HOST_ERRORS = ("macOS host checks did not report success", "selected macOS application harness did not report success",
                     "selected ios: missing successful host verification")


# The validation job's step that records a waiver, so later plans never take the run as proof the macOS tests passed.
WAIVER_STEP = "Record the waived macOS host job"


def macos_waived(jobs):
    """Whether this run attempt passed its gate by waiving the macOS host job (see `waive_unacquired_macos_host`)."""
    return any(job.get("name") == "validation" and step.get("name") == WAIVER_STEP and step.get("conclusion") == "success"
               for job in jobs for step in job.get("steps") or [])


def waive_unacquired_macos_host(errors, plan, environment, client=api):
    """Owner decision 21: a pull request does not wait for a macOS host job that never got a runner.

    The Mac tests run elsewhere (the Mac Codex session), so this is a visible note instead of a red gate. It
    applies only to a plain pull request plan, only to the macOS host job, and only when every unsuccessful
    job of the attempt is that job without a step and with GitHub's exact "not acquired" annotation (see
    `unacquired_macos_jobs`) and every gate error is one that job's absence causes. A macOS job that ran
    and failed, any other unsuccessful lane, a draft, master and release runs, or any doubt keeps the gate red.
    Returns (errors, notes)."""
    if not errors or not isinstance(plan, dict):
        return errors, []
    if environment.get("GITHUB_EVENT_NAME") != "pull_request":
        return errors, []
    if (plan.get("tier") != "pr" or plan.get("draft") is not False or plan.get("candidate_build") is not False
            or any(key in plan for key in ("master", "reused")) or plan.get("macos_host") != "host"):
        return errors, []
    if not all(error.startswith("selected host:") or error in MACOS_HOST_ERRORS for error in errors):
        return errors, []
    if lookup_unacquired_macos_jobs(environment, client) != [MACOS_HOST_JOB_NAME]:
        return errors, []
    return [], [f"macOS runner not acquired for {MACOS_HOST_JOB_NAME}: its tests did not run in this run and are not "
                f"required; the Mac test session covers them. Ignored: {'; '.join(errors)}"]


def gate(plan, needs):
    errors = []
    if needs.get("plan", {}).get("result") != "success":
        errors.append("change detection did not succeed")
    if needs.get("helpers", {}).get("result") != "success":
        errors.append("validation helper checks did not succeed")
    if not isinstance(plan, dict) or set(LANES) - plan.keys():
        return errors + ["validation plan is missing or incomplete"]
    tier = plan.get("tier")
    if tier not in ("pr", "full", "release"):
        return errors + ["validation tier is missing or invalid"]
    draft, deferred = plan.get("draft", False), plan.get("deferred", [])
    if (type(draft) is not bool or not isinstance(deferred, list)
            or not set(deferred) <= set(DRAFT_DEFERRED + DRAFT_OPTIONAL)
            or (draft and tier != "pr") or (deferred and not draft)):
        errors.append("draft selection is missing or invalid")
    elif draft:
        message = DRAFT_MESSAGE
        if deferred:
            message += f" Deferred lanes: {', '.join(deferred)}."
        errors.append(message)
    candidate = plan.get("candidate_build")
    if type(candidate) is not bool:
        errors.append("unsigned candidate selection is missing or invalid")
    elif needs.get("candidate", {}).get("result") not in (("success",) if candidate else ("success", "skipped")):
        errors.append("unsigned candidate packages did not meet the validation plan")
    macos_host = plan.get("macos_host")
    if (macos_host not in ("skip", "host", "packages")
            or (macos_host != "skip" and plan["host"] is not True)
            or (macos_host == "packages" and (plan["packages"] is not True or tier != "full"))
            or (tier in ("full", "release") and macos_host == "skip")):
        errors.append("macOS host routing is missing or invalid")
    elif macos_host != "skip" and needs.get(macos_host, {}).get("outputs", {}).get("macos-host-verified") != "true":
        errors.append("macOS host checks did not report success")
    macos_app = plan.get("macos_app", False)
    if type(macos_app) is not bool or (macos_app and (tier != "pr" or macos_host not in ("host", "packages"))):
        errors.append("macOS application harness selection is missing or invalid")
    elif macos_app and needs.get(macos_host, {}).get("outputs", {}).get(MACOS_APP_VERIFIED) != "true":
        errors.append("selected macOS application harness did not report success")
    if "incremental" in plan:
        try:
            incremental_record(plan["incremental"])
        except ValueError as error:
            errors.append(str(error))
        if tier != "pr":
            errors.append("only pull request validation can plan from an earlier ready run")
    if "master" in plan:
        try:
            record = master_record(plan["master"])
        except ValueError as error:
            errors.append(str(error))
            record = None
        if tier != "pr" or candidate is not False or draft is not False or any(
                key in plan for key in ("incremental", "reused", "draft_reused", "version_only")):
            errors.append("a scoped master plan is a plain pull request tier plan")
        if record and record["pr_run"] and (macos_host != "skip" or any(plan.get(lane) for lane in LANES)):
            errors.append("a master commit its pull request run already tested still selects lanes")
        elif record and not record["pr_run"]:
            try:
                expected = select(record["paths"], master=record)
            except ValueError as error:
                expected = {"error": str(error)}
            if plan != expected:
                errors.append("a scoped master plan does not match the selection for its recorded paths")
    reused = []
    if "reused" in plan:
        try:
            reused = reused_lanes(plan["reused"])
        except ValueError as error:
            errors.append(str(error))
        if tier != "release" or candidate is not True:
            errors.append("only a master candidate can reuse pull request results")
        if any(plan.get(lane) is not False for lane in reused if lane in LANES):
            errors.append("a reused lane is still selected")
    if "draft_reused" in plan:
        try:
            from_draft = draft_reuse_record(plan["draft_reused"])["lanes"]
        except ValueError as error:
            errors.append(str(error))
            from_draft = []
        if tier != "pr" or draft is not False or "reused" in plan:
            errors.append("only a ready pull request run can reuse its draft run's results")
        if any(plan.get(lane) is not False for lane in from_draft if lane in LANES):
            errors.append("a lane reused from the draft run is still selected")
        if "macos-host" in from_draft and (macos_host != "skip" or macos_app is not False):
            errors.append("macOS host checks reused from the draft run are still routed")
        if "host-linux" in from_draft and macos_host == "skip" and plan["host"] is not False:
            errors.append("host checks reused from the draft run are still selected")
        reused = [*reused, *from_draft]
    if "version_only" in plan and (plan["version_only"] is not True or tier != "pr" or "incremental" in plan
                                   or (plan["host"] is not True and "host-linux" not in reused) or macos_host != "skip"
                                   or any(plan.get(lane) for lane in LANES if lane != "host")):
        errors.append("version-only selection is missing or invalid")
    for lane in LANES:
        if (lane == "fuzz" and not isinstance(plan[lane], list)) or (lane != "fuzz" and type(plan[lane]) is not bool):
            errors.append(f"invalid selection for {lane}")
            continue
        result = needs.get(lane, {}).get("result")
        selected = bool(plan[lane])
        if lane in HOST_VERIFICATIONS:
            on_host = plan.get(f"{lane}_on_host")
            has_host = (macos_host in ("host", "packages") if lane == "ios"
                        else plan["host"] is True and "host-linux" not in reused)
            eligible = selected and has_host
            if (type(on_host) is not bool or (on_host and not eligible)
                    or (tier != "pr" and on_host != eligible)):
                errors.append(f"host routing is missing or invalid for {lane}")
            if on_host is True:
                job = macos_host if lane == "ios" else "host"
                evidence = needs.get(job, {}).get("outputs", {}).get(HOST_VERIFICATIONS[lane])
                if result != "skipped" or evidence != "true":
                    errors.append(f"selected {lane}: missing successful host verification")
                continue
        if selected and result != "success":
            if lane in ADVISORY_LANES and result in ("failure", "cancelled"):
                continue
            errors.append(f"selected {lane}: {result or 'missing'}")
        elif not selected and result not in ("success", "skipped"):
            errors.append(f"unselected {lane}: unexpected {result or 'missing'}")
    return errors


def advisory_warnings(plan, needs):
    if not isinstance(plan, dict):
        return []
    warnings = []
    for lane in ADVISORY_LANES:
        if bool(plan.get(lane)):
            result = needs.get(lane, {}).get("result")
            if result in ("failure", "cancelled"):
                warnings.append(f"advisory {lane}: {result} (non-blocking)")
    return warnings


def lookup_reuse(environment, client=api):
    """A master candidate's reusable PR evidence; any doubt or error runs every lane."""
    if environment.get("REUSE_PR_RESULTS", "") != "true":
        return None
    try:
        reuse = find_reuse(environment["HEAD_SHA"], environment["GITHUB_REPOSITORY"], client)
        if reuse is not None:
            reused_lanes(reuse)
    except Exception as error:  # noqa: BLE001 - fail toward running tests, never toward skipping them
        print(f"::warning::Not reusing pull request results; running every lane: {error}", file=sys.stderr)
        reuse = None
    report = (f"Reusing ready PR run {reuse['run_id']} attempt {reuse['attempt']} (head {reuse['head_sha']}, "
              f"tree {reuse['tree']}) for: {', '.join(reuse['lanes'])}" if reuse
              else "No ready PR run qualified for this tree; running every lane.")
    print(report, file=sys.stderr)
    if summary := environment.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(report + "\n")
    return reuse


# ------------------------------------------------- incremental PR planning
#
# After a pull request passed a ready run, a later push (often a merge from
# master to resolve a conflict) plans only from what the PR's own patch
# changed since that run's head. See docs/ci.md, "Planning a PR push from its
# last ready run".
INCREMENTAL_ACTIONS = ("synchronize", "ready_for_review", "reopened")
INCREMENTAL_FIELDS = {"run_id", "attempt", "head_sha", "paths"}
# Files that define what a plan selects. If either side changed them since the
# earlier run, that run was planned under another contract: plan everything.
PLAN_CONTRACT = (*CI, "fuzz/Cargo.toml")


def incremental_record(record):
    """Validate the shape of an incremental-plan record and return it."""
    if (not isinstance(record, dict) or set(record) != INCREMENTAL_FIELDS
            or type(record["run_id"]) is not int or record["run_id"] < 1
            or type(record["attempt"]) is not int or record["attempt"] < 1
            or not isinstance(record["head_sha"], str) or not re.fullmatch(r"[0-9a-f]{40}", record["head_sha"])
            or not isinstance(record["paths"], list) or not all(isinstance(path, str) and path for path in record["paths"])
            or record["paths"] != sorted(set(record["paths"]))):
        raise ValueError("invalid earlier ready run evidence")
    return record


def git(*arguments, cwd=None):
    return subprocess.check_output(["git", *arguments], text=True, cwd=cwd, timeout=120)


def single_merge_base(first, second, cwd=None):
    bases = git("merge-base", "--all", first, second, cwd=cwd).split()
    if len(bases) != 1:
        raise ValueError(f"{first} and {second} have {len(bases)} merge bases")
    return bases[0]


def is_ancestor(ancestor, descendant, cwd=None):
    """True or False; anything else (a missing commit) raises."""
    result = subprocess.run(["git", "merge-base", "--is-ancestor", ancestor, descendant],
                            cwd=cwd, capture_output=True, text=True, timeout=120)
    if result.returncode not in (0, 1):
        raise ValueError(f"cannot compare {ancestor} with {descendant}: {result.stderr.strip()}")
    return result.returncode == 0


def tree_entries(commit, cwd=None):
    """{path: "mode type object"} for every file of a commit."""
    entries = {}
    for record in git("ls-tree", "-r", "-z", "--full-tree", commit, cwd=cwd).split("\0"):
        if record:
            meta, path = record.split("\t", 1)
            entries[path] = meta
    return entries


def changed(before, after):
    return {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)}


def patch_delta(old_base, old_head, new_base, new_head):
    """Paths whose PR-side change differs between two heads, and master's own changes.

    Each argument is a tree (tree_entries). A path counts when the pair (its
    file at the merge base, its file at the head) differs: the PR changed it
    again, reverted it, or master changed a file the PR also changes, which the
    earlier run never tested in this combination. A path only master changed
    is in neither PR diff and is not counted.
    """
    old_patch, new_patch = changed(old_base, old_head), changed(new_base, new_head)
    delta = sorted(path for path in old_patch | new_patch
                   if (old_base.get(path), old_head.get(path)) != (new_base.get(path), new_head.get(path)))
    return delta, changed(old_base, new_base)


def master_changes(since, until, cwd=None):
    """Every path any commit in since..until changed, reverted changes included.

    Every commit is walked, merged branches too. A merge commit is diffed
    against its first parent, so an edit that exists only in a merge's result
    counts; plain `git log` lists no files for merges.
    """
    if not is_ancestor(since, until, cwd):
        raise ValueError(f"{since} is not an ancestor of the base {until}")
    output = git("log", "--format=", "--name-only", "--no-renames", "--diff-merges=first-parent", "-z",
                 f"{since}..{until}", cwd=cwd)
    return {path.strip("\n") for path in output.split("\0") if path.strip("\n")}


def qualifying_run(run_id, attempt, repository, number, client):
    """The latest attempt of an earlier ready PR run of this PR, or None."""
    run = client(f"repos/{repository}/actions/runs/{int(run_id)}/attempts/{int(attempt)}")
    if not (run.get("id") == run_id and run.get("run_attempt") == attempt
            and run.get("event") == "pull_request" and run.get("path", "").partition("@")[0] == WORKFLOW
            and (run.get("repository") or {}).get("full_name") == repository
            and (run.get("head_repository") or {}).get("full_name") == repository
            and run.get("status") == "completed" and run.get("conclusion") == "success"
            and re.fullmatch(r"[0-9a-f]{40}", run.get("head_sha") or "")
            and number in [pull.get("number") for pull in run.get("pull_requests") or []]):
        return None
    conclusions = {}
    jobs = run_jobs(repository, run_id, attempt, client)
    for job in jobs:
        conclusions.setdefault(job.get("name"), []).append(job.get("conclusion"))
    # A draft run always fails its aggregate, so success proves it was ready. A run that waived its
    # macOS host job passed without those tests, so a later push cannot plan from it.
    if any(conclusions.get(name) != ["success"] for name in ("plan", "helpers", "validation")) or macos_waived(jobs):
        return None
    return run


def find_incremental(environment, client=api, cwd=None):
    """The newest ready run of this PR at an ancestor head, and the paths to plan; or None."""
    repository, head, base = environment["GITHUB_REPOSITORY"], environment["HEAD_SHA"], environment["BASE_SHA"]
    number, branch = int(environment["PR_NUMBER"]), environment["HEAD_REF"]
    if environment.get("HEAD_REPOSITORY") != repository:
        raise ValueError("the pull request comes from a fork")
    # No `status` filter, for the reason given in find_draft_reuse: the list
    # only proposes runs, and qualifying_run reads each one again. The page now
    # holds failed and cancelled runs too, so it is the largest GitHub serves.
    runs = client(f"repos/{repository}/actions/workflows/validation.yml/runs?event=pull_request"
                  f"&branch={quote(branch, safe='')}&per_page={BRANCH_PR_RUNS}")["workflow_runs"]
    for listed in sorted(runs, key=lambda run: (run["created_at"], run["id"]), reverse=True):
        if (listed.get("head_branch") != branch or listed.get("conclusion") != "success"
                or number not in [pull.get("number") for pull in listed.get("pull_requests") or []]):
            continue
        run = qualifying_run(listed["id"], listed["run_attempt"], repository, number, client)
        if run is None:
            continue
        old_head = run["head_sha"]
        if not is_ancestor(old_head, head, cwd):
            # A force-push or rebase: the newest ready run decides. Never fall
            # back to an older run whose head the PR also abandoned.
            raise ValueError(f"ready run {run['id']} head {old_head} is not an ancestor of {head}")
        old_base, new_base = single_merge_base(base, old_head, cwd), single_merge_base(base, head, cwd)
        trees = {commit: tree_entries(commit, cwd) for commit in {old_base, old_head, new_base, head}}
        delta, _ = patch_delta(trees[old_base], trees[old_head], trees[new_base], trees[head])
        # This run tests the PR merged with BASE_SHA, whether or not the PR merged
        # master itself. The earlier run tested it with the base of its time,
        # which GitHub no longer reports; its fork point is a lower bound. Any
        # contract change on master since then, even one later reverted, plans
        # the whole PR.
        contract = sorted({path for path in {*delta, *master_changes(old_base, base, cwd)}
                           if matches([path], PLAN_CONTRACT)})
        if contract:
            raise ValueError(f"planning inputs changed since ready run {run['id']}: {', '.join(contract)}")
        return {"run_id": run["id"], "attempt": run["run_attempt"], "head_sha": old_head, "paths": delta}
    return None


def lookup_incremental(environment, client=api, cwd=None):
    """A PR push's plan from its last ready run; any doubt or error plans the whole PR."""
    if (environment.get("INCREMENTAL_PR_PLAN", "") != "true" or environment.get("EVENT") != "pull_request"
            or environment.get("PR_ACTION") not in INCREMENTAL_ACTIONS):
        return None
    try:
        record = find_incremental(environment, client, cwd)
        if record is not None:
            incremental_record(record)
    except Exception as error:  # noqa: BLE001 - fail toward planning the whole PR, never toward skipping
        print(f"::warning::Planning the whole pull request: {error}", file=sys.stderr)
        record = None
    report = (f"Planning from ready run {record['run_id']} attempt {record['attempt']} (head {record['head_sha']}): "
              f"the PR's patch changed {len(record['paths'])} path(s) since: {', '.join(record['paths']) or 'none'}"
              if record else "No earlier ready run qualified; planning the whole pull request.")
    print(report, file=sys.stderr)
    if summary := environment.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(report + "\n")
    return record


# ------------------------------------------------- draft-to-ready reuse
#
# Marking a draft ready at the commit its draft run already validated reruns
# only what the draft deferred, plus any lane that run did not pass. See
# docs/ci.md, "Reusing the draft run when a PR is marked ready".
DRAFT_REUSE_FIELDS = {"run_id", "attempt", "head_sha", "lanes"}
HOST_TIER_STEP = "Validate the host tier"
IOS_ON_HOST_STEP = "Compile iOS device and simulator adapters and check simulator entitlements"
MACOS_HOST_JOB = "host / host-tests (macos-15)"
# Units a draft run executes exactly as the ready run would: (the jobs of its
# called workflow, the jobs that must have passed). The deferred lanes, fuzz
# (its targets are not in the job record) and helpers always run again. A draft no
# longer runs `windows`; its entry only recognizes older drafts that did.
DRAFT_REUSABLE = {
    "host-linux": ("host / host-tests (ubuntu-24.04, *", (LINUX_CORE_JOB, "host / host-tests (ubuntu-24.04, app)")),
    "macos-host": (MACOS_HOST_JOB, (MACOS_HOST_JOB,)),
    "windows": ("windows / *", ("windows / windows (core)", "windows / windows (app)")),
    "android": ("android / *", ("android / android-check",)),
    "stress": ("stress / *", ("stress / memory",)),
    "ios": ("ios / *", ("ios / compile",)),
    "credentials": ("credentials / *", ("credentials / isolated-broker",)),
}
# Marking a draft ready cancels the run still in progress at that commit. It
# ends within about half a minute; its finished jobs are the evidence. The wait
# is bounded twice: by readings, and by the clock when GitHub answers slowly.
DRAFT_RUN_SETTLE_POLLS, DRAFT_RUN_SETTLE_SECONDS = 24, 5
DRAFT_RUN_SETTLE_BUDGET = DRAFT_RUN_SETTLE_POLLS * DRAFT_RUN_SETTLE_SECONDS
# Collocated verifications: the unit's step in a host job when its own job did not run.
DRAFT_ON_HOST = {"credentials": (LINUX_CORE_JOB, CREDENTIALS_ON_HOST_STEP), "ios": (MACOS_HOST_JOB, IOS_ON_HOST_STEP)}


def draft_reuse_record(record):
    """Validate the shape of a draft-reuse record and return it."""
    lanes = record.get("lanes") if isinstance(record, dict) else None
    if (not isinstance(record, dict) or set(record) != DRAFT_REUSE_FIELDS
            or type(record["run_id"]) is not int or record["run_id"] < 1
            or type(record["attempt"]) is not int or record["attempt"] < 1
            or not isinstance(record["head_sha"], str) or not re.fullmatch(r"[0-9a-f]{40}", record["head_sha"])
            or not isinstance(lanes, list) or not lanes
            or lanes != [lane for lane in DRAFT_REUSABLE if lane in lanes]):
        raise ValueError("invalid draft run evidence")
    return record


def step_passed(job, name):
    return [step.get("conclusion") for step in job.get("steps") or [] if step.get("name") == name] == ["success"]


def draft_covered(lane, jobs):
    """Whether this draft run attempt executed and passed this unit, job by job."""
    pattern, required = DRAFT_REUSABLE[lane]
    matching = [job for job in jobs if fnmatch.fnmatchcase(job.get("name") or "", pattern)]
    if not matching and lane in DRAFT_ON_HOST:
        name, step = DRAFT_ON_HOST[lane]
        host = [job for job in jobs if job.get("name") == name]
        return len(host) == 1 and host[0].get("conclusion") == "success" and step_passed(host[0], step)
    names = [job["name"] for job in matching]
    return (all(names.count(name) == 1 for name in required)
            and all(job.get("conclusion") == "success" if job["name"] in required
                    else job.get("conclusion") in ("success", "skipped") for job in matching)
            and all(step_passed(job, HOST_TIER_STEP) for job in matching if job["name"].startswith("host / ")))


def settled_run(run_id, repository, client, sleep):
    """The run once it has completed, waiting out a cancellation in progress; or None."""
    deadline = time.monotonic() + DRAFT_RUN_SETTLE_BUDGET
    for poll in range(DRAFT_RUN_SETTLE_POLLS + 1):
        run = client(f"repos/{repository}/actions/runs/{int(run_id)}")
        if run.get("status") == "completed":
            return run
        if poll == DRAFT_RUN_SETTLE_POLLS or time.monotonic() + DRAFT_RUN_SETTLE_SECONDS > deadline:
            break
        sleep(DRAFT_RUN_SETTLE_SECONDS)
    return None


def draft_run_record(run_id, repository, number, branch, head, client, sleep=time.sleep):
    """The units the latest attempt of a completed run of this PR at `head` passed, or None."""
    run = settled_run(run_id, repository, client, sleep)
    if run is None:
        return None
    attempt = run.get("run_attempt")
    if not (run.get("id") == run_id and type(attempt) is int and attempt >= 1
            and run.get("event") == "pull_request" and run.get("path", "").partition("@")[0] == WORKFLOW
            and (run.get("repository") or {}).get("full_name") == repository
            and (run.get("head_repository") or {}).get("full_name") == repository
            and run.get("head_branch") == branch and run.get("head_sha") == head
            and run.get("status") == "completed" and run.get("conclusion") in ("success", "failure", "cancelled")
            and number in [pull.get("number") for pull in run.get("pull_requests") or []]):
        return None
    jobs = run_jobs(repository, run_id, attempt, client)
    conclusions = {}
    for job in jobs:
        conclusions.setdefault(job.get("name"), []).append(job.get("conclusion"))
    if any(conclusions.get(name) != ["success"] for name in ("plan", "helpers")):
        return None
    # A run that ended by itself reached its aggregate's verdict. A cancelled run
    # (marking the PR ready cancels the draft run in progress) has none to
    # reach: each unit below still counts only when every job of it finished
    # and passed, and a job the cancellation stopped or never started did not.
    if run["conclusion"] != "cancelled" and conclusions.get("validation") not in (["success"], ["failure"]):
        return None
    lanes = [lane for lane in DRAFT_REUSABLE if draft_covered(lane, jobs)]
    return {"run_id": run_id, "attempt": attempt, "head_sha": head, "lanes": lanes} if lanes else None


def find_draft_reuse(environment, client=api, cwd=None, sleep=time.sleep):
    """The newest earlier run of this PR at this very commit, and the units it passed; or None."""
    repository, head, base = environment["GITHUB_REPOSITORY"], environment["HEAD_SHA"], environment["BASE_SHA"]
    number, branch = int(environment["PR_NUMBER"]), environment["HEAD_REF"]
    if environment.get("HEAD_REPOSITORY") != repository:
        raise ValueError("the pull request comes from a fork")
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError("invalid head commit")
    # No `status` filter: with one, GitHub's list has left out a finished run
    # of the commit that the same query without it returned (#617's draft run),
    # and a run this one is cancelling is not completed yet. Each run is read
    # again by id below, and that reading decides.
    runs = client(f"repos/{repository}/actions/workflows/validation.yml/runs?event=pull_request"
                  f"&branch={quote(branch, safe='')}&head_sha={head}&per_page={RECENT_PR_RUNS}")["workflow_runs"]
    # Earlier runs only: run ids grow, and this run is in the list too.
    current = int(environment["GITHUB_RUN_ID"])
    runs = [run for run in runs if run.get("head_sha") == head and run.get("head_branch") == branch
            and type(run.get("id")) is int and run["id"] < current
            and number in [pull.get("number") for pull in run.get("pull_requests") or []]]
    if not runs:
        return None
    # The newest earlier run at this commit decides; never an older one.
    newest = max(runs, key=lambda run: (run["created_at"], run["id"]))
    record = draft_run_record(newest["id"], repository, number, branch, head, client, sleep)
    if record is None:
        return None
    # That run tested this commit merged with an earlier base. Master changes
    # since the PR's fork point to files the PR changes, or to the planner
    # contract, were not in that combination: rerun everything.
    fork = single_merge_base(base, head, cwd)
    patch = changed(tree_entries(fork, cwd), tree_entries(head, cwd))
    since = master_changes(fork, base, cwd)
    contract = sorted(path for path in since if matches([path], PLAN_CONTRACT))
    if contract:
        raise ValueError(f"planning inputs changed on master since run {record['run_id']}: {', '.join(contract)}")
    overlap = sorted(since & patch)
    if overlap:
        raise ValueError(f"master changed files this pull request changes: {', '.join(overlap)}")
    return record


def advisories_unproven(whole, planned):
    """Whether this plan runs the advisory check and a whole-PR plan would not.

    The Linux and Android lanes take that check as an input. A draft run that
    planned the whole pull request ran them without it, while this run plans
    from what changed since an earlier ready run (a lockfile put back, say).
    Its lanes are then no evidence for this plan.
    """
    return matches(planned, ADVISORIES) and not matches(whole, ADVISORIES)


def lookup_draft_reuse(environment, client=api, cwd=None, sleep=time.sleep):
    """A ready-for-review run's evidence from the draft run at its commit; any doubt reruns every lane."""
    if (environment.get("DRAFT_READY_REUSE", "") != "true" or environment.get("EVENT") != "pull_request"
            or environment.get("PR_ACTION") != "ready_for_review" or environment.get("DRAFT", "false") != "false"):
        return None
    try:
        record = find_draft_reuse(environment, client, cwd, sleep)
        if record is not None:
            draft_reuse_record(record)
    except Exception as error:  # noqa: BLE001 - fail toward running lanes, never toward skipping them
        print(f"::warning::Not reusing the draft run; running every selected lane: {error}", file=sys.stderr)
        record = None
    report = (f"Draft run {record['run_id']} attempt {record['attempt']} passed this commit "
              f"({record['head_sha']}) for: {', '.join(record['lanes'])}; not running those again"
              if record else "No earlier run at this commit qualified; running every selected lane.")
    print(report, file=sys.stderr)
    if summary := environment.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(report + "\n")
    return record


# ------------------------------------------------- version-only changes
#
# A release pull request only rewrites the workspace version
# (tools/bump-version.py) and prose. See docs/ci.md, "Narrow PR plans".
TOML_VERSION = re.compile(r'version = "([^"\n]+)"')
JSON_VERSION = re.compile(r'  "version": "([^"\n]+)",?')


def workspace_version(commit, cwd=None):
    return tomllib.loads(git("show", f"{commit}:Cargo.toml", cwd=cwd))["workspace"]["package"]["version"]


def version_lines_only(path, before, after, old, new):
    """Whether `after` is `before` with only this file's own version lines moved from old to new."""
    before, after = before.split("\n"), after.split("\n")
    if len(before) != len(after):
        return False
    # nsh.json's top-level field (two-space indent); a TOML key at column 0.
    pattern = JSON_VERSION if path.endswith(".json") else TOML_VERSION
    for index, (line, changed_line) in enumerate(zip(before, after)):
        if line == changed_line:
            continue
        first, second = pattern.fullmatch(line), pattern.fullmatch(changed_line)
        if not first or not second or (first[1], second[1]) != (old, new):
            return False
        if path.endswith(".lock"):
            # A workspace package entry: [[package]], its name, then its version,
            # and no registry or git `source` (only third-party entries have one).
            start = index
            while start > 0 and after[start - 1] != "":
                start -= 1
            stop = after.index("", index) if "" in after[index:] else len(after)
            entry = after[start:stop]
            if (entry[:1] != ["[[package]]"] or len(entry) < 3 or not entry[1].startswith("name = ")
                    or entry[2] != changed_line or any(field.startswith("source = ") for field in entry)):
                return False
        elif path.endswith(".toml"):
            sections = [header for header in before[:index] if header.startswith("[")]
            if sections[-1:] not in (["[package]"], ["[workspace.package]"]):
                return False
    return True


def bumped_everywhere(head, old, new, cwd=None):
    """Whether every version file at `head` carries the new version: none left stale."""
    for path in VERSION_FILES:
        try:
            text = git("show", f"{head}:{path}", cwd=cwd)
        except subprocess.CalledProcessError:
            continue  # This checkout has no such file.
        if path.endswith(".json"):
            if json.loads(text).get("version") != new:
                return False
        elif path.endswith(".lock"):
            # A path (workspace) package still at the old version is stale.
            for entry in text.split("\n\n"):
                fields = entry.strip().split("\n")
                if (fields[:1] == ["[[package]]"] and f'version = "{old}"' in fields
                        and not any(field.startswith("source = ") for field in fields)):
                    return False
        else:
            manifest = tomllib.loads(text)
            package = manifest.get("workspace", {}).get("package") if path == "Cargo.toml" else manifest.get("package")
            if (package or {}).get("version") != new:
                return False
    return True


def version_bump_only(base, head, cwd=None):
    """Whether `head` changes only the workspace version, prose, and raises coverage floors."""
    paths = git("diff", "--name-only", "--no-renames", "-z", base, head, cwd=cwd).split("\0")[:-1]
    code = [path for path in paths if not documentation(path)]
    if "Cargo.toml" not in code or not set(code) <= {*VERSION_FILES, COVERAGE_FLOORS}:
        return False
    try:
        old, new = workspace_version(base, cwd), workspace_version(head, cwd)
        if old == new:
            return False
        for path in code:
            try:
                before, after = git("show", f"{base}:{path}", cwd=cwd), git("show", f"{head}:{path}", cwd=cwd)
            except subprocess.CalledProcessError:
                return False  # Added or deleted: not a version bump.
            if path == COVERAGE_FLOORS:
                old_floors, new_floors = tomllib.loads(before), tomllib.loads(after)
                if old_floors.keys() != new_floors.keys() or any(
                        type(new_floors[crate]) not in (int, float) or not floor <= new_floors[crate] <= 100
                        for crate, floor in old_floors.items()):
                    return False
                continue
            if not version_lines_only(path, before, after, old, new):
                return False
            if path.endswith(".json") and {**json.loads(before), "version": new} != json.loads(after):
                return False
        return bumped_everywhere(head, old, new, cwd)
    except (ValueError, KeyError, AttributeError, TypeError):
        return False  # Unparsable JSON or TOML, or no workspace version: plan it normally.


def lookup_version_only(environment, cwd=None):
    """Whether this pull request is a version bump; any doubt plans it normally."""
    if environment.get("EVENT") != "pull_request":
        return False
    try:
        fork = single_merge_base(environment["BASE_SHA"], environment["HEAD_SHA"], cwd)
        version_only = version_bump_only(fork, environment["HEAD_SHA"], cwd)
    except Exception as error:  # noqa: BLE001 - fail toward the ordinary plan (invalid JSON or TOML too)
        print(f"::warning::Not treating this pull request as a version bump: {error}", file=sys.stderr)
        return False
    if version_only:
        report = ("Version bump: changes are limited to workspace version strings, prose, and coverage floor increases. "
                  "Linux host checks and helpers "
                  "run here; the merge to master builds and fully validates the release candidate.")
        print(report, file=sys.stderr)
        if summary := environment.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as stream:
                stream.write(report + "\n")
    return version_only


# ------------------------------------------------- scoped master pushes
#
# A master push validates what changed since the last master commit whose
# Validation passed, at the pull request tier. While a release is pending (the
# workspace version changed, or its v<version> tag does not exist yet) every
# push builds the full release candidate instead. See docs/ci.md, "Master pushes".
MASTER_FIELDS = {"base", "run_id", "paths", "pr_run"}


def master_record(record):
    """Validate the shape of a scoped master record and return it."""
    pr_run = record.get("pr_run") if isinstance(record, dict) else None
    if (not isinstance(record, dict) or set(record) != MASTER_FIELDS
            or not isinstance(record["base"], str) or not re.fullmatch(r"[0-9a-f]{40}", record["base"])
            or type(record["run_id"]) is not int or record["run_id"] < 1
            or not isinstance(record["paths"], list) or not all(isinstance(path, str) and path for path in record["paths"])
            or record["paths"] != sorted(set(record["paths"]))
            or not (pr_run is None or (isinstance(pr_run, dict) and set(pr_run) == {"run_id", "attempt"}
                                       and all(type(pr_run[key]) is int and pr_run[key] >= 1 for key in pr_run)))):
        raise ValueError("invalid scoped master evidence")
    return record


def last_validated_master(repository, head, client, cwd=None):
    """The newest successful master push Validation run at an ancestor of `head`."""
    runs = client(f"repos/{repository}/actions/workflows/validation.yml/runs?branch=master&event=push"
                  f"&status=success&per_page={RECENT_PR_RUNS}")["workflow_runs"]
    for run in sorted(runs, key=lambda run: (run["created_at"], run["id"]), reverse=True):
        if (run.get("event") == "push" and run.get("head_branch") == "master"
                and run.get("path", "").partition("@")[0] == WORKFLOW and run.get("conclusion") == "success"
                and (run.get("repository") or {}).get("full_name") == repository
                and (run.get("head_repository") or {}).get("full_name") == repository
                and re.fullmatch(r"[0-9a-f]{40}", run.get("head_sha") or "") and run["head_sha"] != head):
            if not is_ancestor(run["head_sha"], head, cwd):
                raise ValueError(f"validated master commit {run['head_sha']} is not an ancestor of {head}")
            return run
    raise ValueError("no successful master Validation run to plan from")


def tagged(version, cwd=None):
    """The commit tag v<version> points at, or None."""
    result = subprocess.run(["git", "rev-parse", "-q", "--verify", f"refs/tags/v{version}^{{commit}}"],
                            cwd=cwd, capture_output=True, text=True, timeout=120)
    return result.stdout.strip() if result.returncode == 0 else None


def targets_master(run, base, repository, cwd=None):
    """Whether this PR run tested a pull request into master whose base `base` already contains.

    Its plan then covered every path that base..head changes: a PR into
    another branch planned only its diff from that branch.
    """
    for pull in run.get("pull_requests") or []:
        target = pull.get("base") or {}
        if (target.get("ref") == "master" and (target.get("repo") or {}).get("url", "").endswith(f"/repos/{repository}")
                and re.fullmatch(r"[0-9a-f]{40}", target.get("sha") or "")):
            try:
                if is_ancestor(target["sha"], base, cwd):
                    return True
            except ValueError:
                continue
    return False


def find_scoped_master(environment, client=api, cwd=None):
    """(the scoped plan's record, None), or (None, why) when this push builds the release candidate."""
    repository, head = environment["GITHUB_REPOSITORY"], environment["HEAD_SHA"]
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError("invalid head commit")
    version = workspace_version(head, cwd)
    tag = tagged(version, cwd)
    if tag is None:
        return None, f"v{version} is not tagged yet, so a release is pending"
    if tag == head:
        return None, f"v{version} already tags this commit"
    run = last_validated_master(repository, head, client, cwd)
    base = run["head_sha"]
    if workspace_version(base, cwd) != version:
        return None, f"the workspace version changed since validated master {base}"
    paths = sorted(set(git("diff", "--name-only", "--no-renames", "-z", base, head, cwd=cwd).split("\0")[:-1]))
    record = {"base": base, "run_id": run["id"], "paths": paths, "pr_run": None}
    # Every earlier commit is validated and this one is exactly the tree a
    # passing ready run of its pull request tested: nothing is left to run.
    if git("rev-parse", f"{head}^1", cwd=cwd).strip() == base:
        for listed in tree_runs(head, repository, client):
            tested = tested_tree_run(listed["id"], listed["run_attempt"], repository, head, client)
            if tested and targets_master(tested[0], base, repository, cwd):
                record["pr_run"] = {"run_id": listed["id"], "attempt": listed["run_attempt"]}
                break
    return record, None


def lookup_scoped_master(environment, client=api, cwd=None):
    """A master push's scoped plan; a version change or any doubt builds the full candidate."""
    if environment.get("SCOPED_MASTER", "") != "true" or environment.get("EVENT") != "push":
        return None
    try:
        record, reason = find_scoped_master(environment, client, cwd)
        if record is not None:
            master_record(record)
    except Exception as error:  # noqa: BLE001 - fail toward the full candidate, never toward skipping
        print(f"::warning::Building the full release candidate: {error}", file=sys.stderr)
        record, reason = None, str(error)
    if record is None:
        report = f"Building the full release candidate: {reason}."
    elif record["pr_run"]:
        report = (f"Validated master {record['base']} (run {record['run_id']}) is this commit's parent, and ready "
                  f"pull request run {record['pr_run']['run_id']} attempt {record['pr_run']['attempt']} passed "
                  "this exact tree: no lanes to run again.")
    else:
        report = (f"Planning from validated master {record['base']} (run {record['run_id']}): "
                  f"{len(record['paths'])} path(s) changed since: {', '.join(record['paths']) or 'none'}")
    print(report, file=sys.stderr)
    if summary := environment.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(report + "\n")
    return record


def changed_paths(environment=os.environ):
    event = environment["EVENT"]
    if event == "workflow_dispatch":
        return subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", "HEAD^..HEAD"], text=True).split("\0")[:-1]
    if event not in ("pull_request", "push", "merge_group"):
        return []
    base = environment["BASE_SHA"]
    head = environment["HEAD_SHA"]
    if not base or not head or set(base) == {"0"}:
        raise ValueError("change detection requires valid base and head commits")
    comparison = base + ("..." if event == "pull_request" else "..") + head
    return subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", comparison], text=True).split("\0")[:-1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("plan", "gate"))
    args = parser.parse_args()
    if args.action == "gate":
        warnings, notes = [], []
        try:
            plan_obj = json.loads(os.environ.get("PLAN", "{}"))
            needs_obj = json.loads(os.environ["NEEDS"])
            errors = gate(plan_obj, needs_obj)
            errors, notes = waive_unacquired_macos_host(errors, plan_obj, os.environ)
            errors = diagnose_gate_failure(errors, os.environ)
            warnings = advisory_warnings(plan_obj, needs_obj) + notes
        except (ValueError, KeyError, TypeError) as error:
            errors = [f"invalid validation evidence: {error}"]
        if errors and errors[0].startswith("macOS runner not acquired: re-run"):
            print(f"::error::{errors[0]}")
        for warning in warnings:
            print(f"::warning::{warning}")
            print(warning, file=sys.stderr)
        for error in errors:
            print(error, file=sys.stderr)
        if (errors or warnings) and (summary := os.environ.get("GITHUB_STEP_SUMMARY")):
            with open(summary, "a", encoding="utf-8") as stream:
                if errors:
                    stream.write("## Validation gate\n\n")
                    stream.writelines(f"- {error}\n" for error in errors)
                if warnings:
                    stream.write("## Advisory lanes\n\n")
                    stream.writelines(f"- {warning}\n" for warning in warnings)
        if notes and (output := os.environ.get("GITHUB_OUTPUT")):
            with open(output, "a", encoding="utf-8") as stream:
                stream.write("macos_waived=true\n")
        if len(errors) == 1 and errors[0].startswith(DRAFT_MESSAGE) and (output := os.environ.get("GITHUB_OUTPUT")):
            with open(output, "a", encoding="utf-8") as stream:
                stream.write("draft_only=true\n")
        return bool(errors)
    event = os.environ["EVENT"]
    tier = os.environ.get("TIER", "") or ("full" if event in ("schedule", "workflow_dispatch") else "pr")
    paths = changed_paths() if tier == "pr" else []
    draft = event == "pull_request" and os.environ.get("DRAFT", "false") == "true"
    candidate_build = os.environ.get("CANDIDATE_BUILD", "false") == "true"
    reuse = incremental = master = None
    if event == "push" and tier == "release" and candidate_build:
        master = lookup_scoped_master(os.environ)
        if master is not None:
            tier, candidate_build = "pr", False
            paths = [] if master["pr_run"] else master["paths"]
        else:
            reuse = lookup_reuse(os.environ)
    version_only = tier == "pr" and master is None and lookup_version_only(os.environ)
    whole = paths
    if tier == "pr" and master is None and not version_only:
        incremental = lookup_incremental(os.environ)
        if incremental is not None:
            paths = incremental["paths"]
    draft_reuse = lookup_draft_reuse(os.environ) if tier == "pr" and master is None and not draft else None
    if draft_reuse is not None and incremental is not None and advisories_unproven(whole, paths):
        print("Not reusing the draft run: this plan adds the advisory check a whole-PR plan leaves out.",
              file=sys.stderr)
        draft_reuse = None
    plan = select(paths, tier, candidate_build=candidate_build, draft=draft, reuse=reuse, incremental=incremental,
                  draft_reuse=draft_reuse, version_only=version_only, master=master,
                  defer_repeated=os.environ.get("DEFER_REPEATED_DRAFT_JOBS") != "false")
    print("plan=" + json.dumps(plan, separators=(",", ":")))
    # Lanes whose results come from another run; ci.yml skips its Linux part for host-linux.
    print("reused_lanes=" + json.dumps(reuse["lanes"] if reuse else plan.get("draft_reused", {}).get("lanes", [])))
    # The earlier ready run this plan relied on, or null for a whole-PR plan.
    print("incremental=" + json.dumps(incremental, separators=(",", ":")))
    for key, value in plan.items():
        if key in ("incremental", "master"):
            continue
        print(f"{key}=" + (str(value).lower() if isinstance(value, bool) else json.dumps(value) if isinstance(value, (list, dict)) else value))
    return 0


if __name__ == "__main__":
    sys.exit(main())
