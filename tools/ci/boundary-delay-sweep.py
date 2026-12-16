#!/usr/bin/env python3
"""Boundary delay sweep runner for headless iptv-app integration scenarios.

Runs selected `iptv-app --test app` scenario modules with the boundary-delay
environment variables (`IPTV_TEST_BOUNDARY_DELAY_MS`,
`IPTV_TEST_BOUNDARY_DELAY_OPERATION`, `IPTV_TEST_BOUNDARY_DELAY_LOG`), parses
the per-scenario JSONL hit logs written by `crates/iptv-runtime/src/boundary_delay.rs`,
and classifies every executed scenario and target:

  - `passed (covered)`           -- test passed and recorded >= 1 matching seam hit
  - `not exercised (0 hits)`     -- test passed with 0 recorded delayed calls
  - `failed`                     -- test failed with >= 1 matching seam hit
  - `failed (not exercised, ...)`-- test failed with 0 recorded delayed calls

Failed scenarios at delays above 60 ms are automatically re-run alone at 60 ms:
  - failures at 60 ms not in `tools/ci/boundary-delay-known-failures.txt` fail
    the nightly run;
  - listed failures at 60 ms are reported with their issue number;
  - listed tests that pass emit a warning so the list shrinks;
  - failures only at higher delays (e.g. 250 ms, passing at 60 ms) are reported
    without failing the job.
"""
from __future__ import annotations

import argparse
from collections.abc import Callable
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
_ORIG_SUBPROCESS_RUN = subprocess.run
APP_TEST_FEATURES = "iptv-runtime/test-support,iptv-app/test-support"
DEFAULT_DELAY_MS = 250
TRIAGE_DELAY_MS = 60
DEFAULT_LIB_TIMEOUT_S = 300
DEFAULT_LIB_RERUN_TIMEOUT_S = 90
LIB_PREFIX = "lib::"
LIB_CHANGED_PREFIXES = (
    "crates/iptv-app/src/",
    "crates/iptv-runtime/src/",
)
LIB_PR_OPERATIONS = ("store_results",)
DEFAULT_KNOWN_FAILURES_PATH = ROOT / "tools/ci/boundary-delay-known-failures.txt"

# Environment variables consumed by crates/iptv-runtime/src/boundary_delay.rs.
DELAY_MS_ENV = "IPTV_TEST_BOUNDARY_DELAY_MS"
OPERATION_SELECTOR_ENV = "IPTV_TEST_BOUNDARY_DELAY_OPERATION"
PHASE_SELECTOR_ENV = "IPTV_TEST_BOUNDARY_DELAY_PHASE"
LOG_ENV = "IPTV_TEST_BOUNDARY_DELAY_LOG"

KNOWN_OPERATIONS = (
    "source_preparation",
    "cast",
    "store_results",
    "file_picks",
    "import_publication",
    "dns",
    "playback_retirement",
    "live_viewing_capacity",
    "recording_startup",
)

# All wired seams run in the default nightly sweep.
DEFAULT_NIGHTLY_OPERATIONS = KNOWN_OPERATIONS

# Scenario modules in crates/iptv-app/tests/app/ exercised per operation.
# For `store_results`, nightly sweeps discover every scenario module from the
# test binary's `--list` output (minus NON_SCENARIO_APP_MODULES); the tuple
# below remains the PR/default mapping seed.
NIGHTLY_SWEEP_TARGETS: dict[str, tuple[str, ...]] = {
    "source_preparation": (
        "casting",
        "ipad_windows",
        "multiview_menu",
        "multiview_by_device",
        "multiview_heard",
        "tv_player",
        "pip_control",
        "recordings",
        "recordings_transport",
        "vod_library",
    ),
    "cast": (
        "casting",
    ),
    "store_results": (
        "store_latency",
        "cold_start",
        "library_management",
        "library_refresh",
        "foundation_repair",
        "backup_restore",
        "vod_library",
    ),
    "file_picks": (
        "backup_restore",
        "cov_sources",
        "cov_sources_assign",
        "library_management",
        "foundation_repair",
    ),
    "import_publication": (
        "cold_start",
        "cold_start_slow_provider",
        "library_refresh",
        "library_cached_epg",
        "guide_check_recovery",
        "foundation_repair",
    ),
    "dns": (
        "foundation_repair",
        "phone_windows",
        "stalker_cancel",
    ),
    "playback_retirement": ("cov_nav", "guide_player_windows",),
    "live_viewing_capacity": ("cov_nav", "guide_player_windows",),
    "recording_startup": ("desktop_workflows",),
}

# Helper and source-scanning modules under crates/iptv-app/tests/app/ that do
# not run headless app scenarios.
NON_SCENARIO_APP_MODULES = frozenset({
    "android_keep_rules",
    "architecture",
    "browse_fixture",
    "catalog_lint",
    "headless",
    "headless_contract",
    "isolated",
    "main",
    "performance",
    "personalization",
    "support",
    "type_drift",
})


@dataclass(frozen=True)
class MappingRule:
    """Explicit mapping from shared source paths to affected modules & seams."""

    prefixes: tuple[str, ...]
    modules: tuple[str, ...]
    operations: tuple[str, ...]


# Explicit mapping from shared code paths to affected scenario modules + seams.
CHANGED_FILE_RULES: tuple[MappingRule, ...] = (
    MappingRule(
        prefixes=(
            "crates/iptv-app/src/stores/cast.rs",
            "crates/iptv-app/src/shell/ports/cast.rs",
            "crates/iptv-app/src/root/cast.rs",
            "crates/iptv-app/src/screens/airplay.rs",
            "crates/iptv-app/src/screens/cast_pairing.rs",
            "crates/iptv-app/src/host/native/casting.rs",
            "crates/iptv-app/src/host/native/casting/",
            "crates/iptv-app/src/host/native/apple_airplay.rs",
            "crates/iptv-app/src/host/native/apple_airplay/",
            "crates/iptv-runtime/src/cast.rs",
            "crates/iptv-runtime/src/cast/",
        ),
        modules=("casting",),
        operations=("cast",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-app/src/stores/cast.rs",
            "crates/iptv-app/src/shell/ports/cast.rs",
            "crates/iptv-app/src/root/cast.rs",
            "crates/iptv-app/src/screens/airplay.rs",
            "crates/iptv-app/src/screens/cast_pairing.rs",
            "crates/iptv-app/src/host/native/casting.rs",
            "crates/iptv-app/src/host/native/casting/",
            "crates/iptv-app/src/host/native/apple_airplay.rs",
            "crates/iptv-app/src/host/native/apple_airplay/",
            "crates/iptv-runtime/src/cast.rs",
            "crates/iptv-runtime/src/cast/",
        ),
        modules=("casting", "ipad_windows", "multiview_menu"),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/recordings/shared.rs",
            "crates/iptv-runtime/src/playback.rs",
            "crates/iptv-runtime/src/playback/",
            "crates/iptv-runtime/src/opening.rs",
            "crates/iptv-runtime/src/opening/",
            "crates/iptv-app/src/playback/",
        ),
        modules=(
            "casting",
            "ipad_windows",
            "multiview_menu",
            "multiview_by_device",
            "multiview_heard",
            "tv_player",
            "pip_control",
            "recordings",
            "recordings_transport",
        ),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=("crates/iptv-runtime/src/boundary_delay.rs",),
        modules=("boundary_delay", "casting"),
        operations=("cast",),
    ),
    MappingRule(
        prefixes=("crates/iptv-runtime/src/boundary_delay.rs",),
        modules=("boundary_delay", "casting", "ipad_windows", "multiview_menu"),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/store_service/",
            "crates/iptv-runtime/src/storage.rs",
            "crates/iptv-runtime/src/store_host.rs",
            "crates/iptv-runtime/src/stored.rs",
            "crates/iptv-runtime/src/data.rs",
            "crates/iptv-runtime/src/data/",
        ),
        modules=(
            "store_latency",
            "cold_start",
            "library_management",
            "library_refresh",
            "foundation_repair",
            "backup_restore",
            "vod_library",
        ),
        operations=("store_results", "source_preparation"),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/vod.rs",
            "crates/iptv-runtime/src/vod/",
            "crates/iptv-import/src/on_demand.rs",
        ),
        modules=("vod_library",),
        operations=("store_results", "source_preparation"),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/picked_files.rs",
            "crates/iptv-runtime/src/file_host.rs",
            "crates/iptv-runtime/src/file_host/",
            "crates/iptv-app/src/host/playlist_files.rs",
            "crates/iptv-app/src/host/playlist_files/",
            "crates/iptv-app/src/host/backup_documents.rs",
        ),
        modules=(
            "backup_restore",
            "cov_sources",
            "cov_sources_assign",
            "library_management",
            "foundation_repair",
        ),
        operations=("file_picks",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-import/src/",
            "crates/iptv-runtime/src/imports.rs",
            "crates/iptv-runtime/src/imports/",
            "crates/iptv-runtime/src/import_state.rs",
            "crates/iptv-runtime/src/data/progress.rs",
            "crates/iptv-runtime/src/data/refresh_scheduler.rs",
            "crates/iptv-runtime/src/data/combined.rs",
            "crates/iptv-runtime/src/data/admission.rs",
            "crates/iptv-runtime/src/data/library.rs",
            "crates/iptv-runtime/src/publish.rs",
            "crates/iptv-runtime/src/publish/",
            "crates/iptv-runtime/src/guides.rs",
            "crates/iptv-runtime/src/guide_checks.rs",
            "crates/iptv-runtime/src/guide_checks/",
            "crates/iptv-runtime/src/guide_repair.rs",
            "crates/iptv-runtime/src/guide_repair/",
            "crates/iptv-runtime/src/library.rs",
            "crates/iptv-runtime/src/library/",
        ),
        modules=(
            "cold_start",
            "cold_start_slow_provider",
            "library_refresh",
            "library_cached_epg",
            "guide_check_recovery",
            "foundation_repair",
        ),
        operations=("import_publication", "source_preparation"),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-net/src/dns_delay.rs",
            "crates/iptv-net/src/public_resolver.rs",
        ),
        modules=(
            "boundary_delay",
            "foundation_repair",
            "phone_windows",
            "stalker_cancel",
        ),
        operations=("dns",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-net/src/",
            "crates/iptv-runtime/src/network.rs",
            "crates/iptv-runtime/src/native/network.rs",
        ),
        modules=(
            "foundation_repair",
            "phone_windows",
            "stalker_cancel",
        ),
        operations=("dns",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-net/src/client.rs",
            "crates/iptv-net/src/cross_origin.rs",
            "crates/iptv-net/src/redirect.rs",
            "crates/iptv-net/src/tls.rs",
            "crates/iptv-net/src/body.rs",
            "crates/iptv-net/src/file.rs",
            "crates/iptv-runtime/src/network.rs",
            "crates/iptv-runtime/src/native/network.rs",
        ),
        modules=(
            "cold_start_slow_provider",
            "foundation_repair",
            "phone_windows",
            "stalker_cancel",
        ),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-net/src/live.rs",
            "crates/iptv-net/src/live/",
            "crates/iptv-net/src/playback.rs",
            "crates/iptv-net/src/playback/",
            "crates/iptv-net/src/recording.rs",
            "crates/iptv-net/src/recording/",
            "crates/iptv-net/src/recording_file.rs",
        ),
        modules=(
            "casting",
            "ipad_windows",
            "multiview_menu",
            "tv_player",
            "recordings",
            "recordings_transport",
        ),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=("crates/iptv-app/src/shell/",),
        modules=("casting",),
        operations=("cast",),
    ),
    MappingRule(
        prefixes=("crates/iptv-app/src/shell/",),
        modules=("casting", "ipad_windows", "multiview_menu", "tv_player", "cold_start"),
        operations=("source_preparation",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/recordings/shared.rs",
            "crates/iptv-app/src/playback/multiview.rs",
            "crates/iptv-app/src/root/live_tune.rs",
            "crates/iptv-app/src/wiring/viewing.rs",
        ),
        modules=NIGHTLY_SWEEP_TARGETS["playback_retirement"],
        operations=("playback_retirement", "live_viewing_capacity",),
    ),
    MappingRule(
        prefixes=(
            "crates/iptv-runtime/src/recordings.rs",
            "crates/iptv-runtime/src/recordings/host.rs",
            "crates/iptv-app/src/shell/desktop.rs",
        ),
        modules=NIGHTLY_SWEEP_TARGETS["recording_startup"],
        operations=("recording_startup",),
    ),
)

TEST_LINE_RE = re.compile(r"^test\s+(\S+)\s+\.\.\.\s+(ok|FAILED|ignored)\b")
TEST_LIST_LINE_RE = re.compile(r"^([a-zA-Z0-9_]+)::.+:\s+test$")
APP_TEST_FILE_RE = re.compile(r"^crates/iptv-app/tests/app/([a-zA-Z0-9_]+)\.rs$")
ISSUE_REF_RE = re.compile(r"^#\d+$")


@dataclass(frozen=True)
class SweepTarget:
    """One invocation of `iptv-app` (`--test app` or `--lib`) for a seam and delay."""

    module: str
    filter_expr: str
    operation: str
    delay_ms: int
    phase: str | None = None
    exact: bool = False
    kind: str = "app"
    timeout_s: int | None = None

    def slug(self) -> str:
        safe_filter = re.sub(r"[^a-zA-Z0-9_.-]+", "_", self.filter_expr).strip("_") or "all"
        parts = [self.operation, f"{self.delay_ms}ms", safe_filter]
        if self.kind == "lib":
            parts.insert(0, "lib")
        if self.phase:
            parts.insert(2 if self.kind == "lib" else 1, re.sub(r"[^a-zA-Z0-9_.-]+", "_", self.phase))
        return "-".join(parts)

    def to_dict(self) -> dict:
        data = {
            "kind": self.kind,
            "module": self.module,
            "filter": self.filter_expr,
            "operation": self.operation,
            "delay_ms": self.delay_ms,
        }
        if self.phase:
            data["phase"] = self.phase
        if self.exact:
            data["exact"] = True
        if self.timeout_s is not None:
            data["timeout_s"] = self.timeout_s
        return data


def normalize_repo_path(path: str) -> str:
    cleaned = path.strip().replace("\\", "/")
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    return cleaned


def default_operations_for_module(module: str) -> tuple[str, ...]:
    if module == "boundary_delay":
        return KNOWN_OPERATIONS
    ops = [op for op in KNOWN_OPERATIONS if module in NIGHTLY_SWEEP_TARGETS.get(op, ())]
    return tuple(ops) if ops else ("source_preparation",)


def _matches_prefix(path: str, prefix: str) -> bool:
    if prefix.endswith("/"):
        return path.startswith(prefix)
    return path == prefix


def map_changed_files(
    changed_files: list[str],
    allowed_operations: tuple[str, ...] | None = None,
) -> list[tuple[str, str]]:
    """Map changed repository paths to deduplicated `(module, operation)` pairs."""
    pairs: list[tuple[str, str]] = []
    seen: set[tuple[str, str]] = set()

    def add(module: str, operation: str) -> None:
        if allowed_operations is not None and operation not in allowed_operations:
            return
        key = (module, operation)
        if key not in seen:
            seen.add(key)
            pairs.append(key)

    for raw_path in changed_files:
        path = normalize_repo_path(raw_path)
        if not path:
            continue

        match = APP_TEST_FILE_RE.match(path)
        if match:
            module = match.group(1)
            if module not in NON_SCENARIO_APP_MODULES:
                for op in default_operations_for_module(module):
                    add(module, op)
            continue

        for rule in CHANGED_FILE_RULES:
            if any(_matches_prefix(path, prefix) for prefix in rule.prefixes):
                for op in rule.operations:
                    for module in rule.modules:
                        add(module, op)

    return pairs


def changed_files_from_git(base_ref: str, root: Path = ROOT) -> list[str]:
    """Return paths changed between `base_ref` and HEAD."""
    for diff_spec in (f"{base_ref}...HEAD", f"{base_ref}..HEAD"):
        proc = subprocess.run(
            ["git", "-C", str(root), "diff", "--name-only", diff_spec],
            capture_output=True,
            text=True,
        )
        if proc.returncode == 0:
            return [line.strip() for line in proc.stdout.splitlines() if line.strip()]
    raise RuntimeError(f"git diff against base ref {base_ref!r} failed: {proc.stderr.strip()}")


def parse_app_test_list(output: str) -> tuple[str, ...]:
    """Extract sorted scenario module names from `iptv-app --test app -- --list`."""
    modules: set[str] = set()
    for line in output.splitlines():
        match = TEST_LIST_LINE_RE.match(line.strip())
        if match:
            module = match.group(1)
            if module not in NON_SCENARIO_APP_MODULES:
                modules.add(module)
    return tuple(sorted(modules))


def list_app_scenario_modules(root: Path = ROOT) -> tuple[str, ...]:
    """Discover all scenario modules from the compiled `iptv-app --test app` binary."""
    cmd = [
        "cargo",
        "test",
        "--locked",
        "-p",
        "iptv-app",
        "--features",
        APP_TEST_FEATURES,
        "--test",
        "app",
        "--",
        "--list",
    ]
    proc = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"failed to list iptv-app scenarios (exit {proc.returncode}): {proc.stderr.strip()}"
        )
    modules = parse_app_test_list(proc.stdout)
    if not modules:
        raise RuntimeError("`iptv-app --test app -- --list` produced zero scenario modules")
    return modules


def discover_app_modules_from_fs(root: Path = ROOT) -> tuple[str, ...]:
    """Discover scenario modules from `crates/iptv-app/tests/app/` without building."""
    app_tests_dir = root / "crates/iptv-app/tests/app"
    modules: set[str] = set()
    if app_tests_dir.is_dir():
        for entry in app_tests_dir.iterdir():
            if entry.is_file() and entry.suffix == ".rs":
                name = entry.stem
            elif entry.is_dir() and (entry / "mod.rs").is_file():
                name = entry.name
            else:
                continue
            if name not in NON_SCENARIO_APP_MODULES:
                modules.add(name)
    return tuple(sorted(modules))


def parse_delay_list(raw: str) -> list[int]:
    values: list[int] = []
    for part in raw.split(","):
        part = part.strip()
        if not part:
            continue
        if not part.isdigit():
            raise ValueError(f"invalid delay_ms value: {part!r} (expected non-negative integer)")
        value = int(part)
        if value not in values:
            values.append(value)
    if not values:
        raise ValueError("at least one delay_ms value is required")
    return values


def parse_operations(raw: str | None, mode: str) -> tuple[str, ...]:
    if not raw or raw.strip().lower() == "all":
        return DEFAULT_NIGHTLY_OPERATIONS if mode == "nightly" else KNOWN_OPERATIONS
    ops: list[str] = []
    for part in raw.split(","):
        op = part.strip()
        if not op:
            continue
        if op not in KNOWN_OPERATIONS:
            known = ", ".join(KNOWN_OPERATIONS)
            raise ValueError(f"unknown operation {op!r}; expected one of: all, {known}")
        if op not in ops:
            ops.append(op)
    if not ops:
        raise ValueError("at least one operation is required")
    return tuple(ops)


def parse_shard(raw: str | None) -> tuple[int, int] | None:
    if not raw or not raw.strip():
        return None
    parts = raw.strip().split("/")
    if len(parts) != 2 or not parts[0].isdigit() or not parts[1].isdigit():
        raise ValueError(f"invalid shard {raw!r}; expected '<index>/<total>' (1-based)")
    index, total = int(parts[0]), int(parts[1])
    if total < 1 or index < 1 or index > total:
        raise ValueError(f"invalid shard {raw!r}; expected 1 <= index <= total")
    return (index, total)


def shard_targets(
    targets: list[SweepTarget],
    shard: tuple[int, int] | None,
) -> list[SweepTarget]:
    if shard is None:
        return list(targets)
    index, total = shard
    return targets[index - 1 :: total]


def parse_known_failures(text: str, source: str = "<known-failures>") -> dict[tuple[str, str], str]:
    """Parse known-failure lines of the form `<operation> <scenario> <#issue>`."""
    entries: dict[tuple[str, str], str] = {}
    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.split("#", 1)[0].strip() if raw_line.lstrip().startswith("#") else raw_line.strip()
        if not line:
            continue
        fields = line.split()
        if len(fields) != 3:
            raise ValueError(
                f"{source}:{lineno}: expected '<operation> <scenario> <#issue>', got {raw_line!r}"
            )
        operation, scenario, issue = fields
        if operation not in KNOWN_OPERATIONS:
            raise ValueError(
                f"{source}:{lineno}: unknown operation {operation!r} (expected one of {', '.join(KNOWN_OPERATIONS)})"
            )
        if "::" not in scenario:
            raise ValueError(
                f"{source}:{lineno}: scenario must be module-qualified (got {scenario!r})"
            )
        if not ISSUE_REF_RE.match(issue):
            raise ValueError(
                f"{source}:{lineno}: issue reference must look like '#123' (got {issue!r})"
            )
        key = (operation, scenario)
        if key in entries:
            raise ValueError(f"{source}:{lineno}: duplicate known failure for {operation} {scenario}")
        entries[key] = issue
    return entries


def load_known_failures(path: Path | None) -> dict[tuple[str, str], str]:
    if path is None:
        return {}
    if not path.is_file():
        raise ValueError(f"known-failures file not found: {path}")
    return parse_known_failures(path.read_text(encoding="utf-8"), source=str(path))


def changed_files_affect_lib(changed_files: list[str]) -> bool:
    for raw_path in changed_files:
        path = normalize_repo_path(raw_path)
        if any(_matches_prefix(path, prefix) for prefix in LIB_CHANGED_PREFIXES):
            return True
    return False


def strip_lib_prefix(name: str) -> str:
    return name[len(LIB_PREFIX) :] if name.startswith(LIB_PREFIX) else name


def build_targets(
    mode: str,
    delays_ms: list[int],
    operations: tuple[str, ...],
    changed_files: list[str] | None = None,
    filter_expr: str | None = None,
    phase: str | None = None,
    store_results_modules: tuple[str, ...] | None = None,
    target_kind: str = "auto",
    lib_timeout_s: int = DEFAULT_LIB_TIMEOUT_S,
) -> list[SweepTarget]:
    """Construct the ordered list of SweepTarget invocations."""
    targets: list[SweepTarget] = []
    clean_filter = filter_expr.strip() if filter_expr else ""
    filter_is_lib = clean_filter.startswith(LIB_PREFIX)
    effective_kind = target_kind
    if effective_kind == "auto":
        if filter_is_lib:
            effective_kind = "lib"
        else:
            effective_kind = "all" if mode == "pr" else "app"
    include_app = effective_kind in ("app", "all") and not filter_is_lib
    include_lib = effective_kind in ("lib", "all") and (not clean_filter or filter_is_lib or effective_kind == "lib")

    if mode == "pr":
        if include_app:
            pairs = map_changed_files(changed_files or [], allowed_operations=operations)
            if clean_filter:
                pairs = [
                    (mod, op)
                    for mod, op in pairs
                    if mod == clean_filter or clean_filter.startswith(f"{mod}::")
                ]
            for delay_ms in delays_ms:
                for mod, op in pairs:
                    expr = clean_filter if clean_filter else f"{mod}::"
                    targets.append(
                        SweepTarget(
                            module=mod,
                            filter_expr=expr,
                            operation=op,
                            delay_ms=delay_ms,
                            phase=phase,
                            kind="app",
                        )
                    )
        if include_lib and changed_files_affect_lib(changed_files or []):
            lib_ops = tuple(op for op in LIB_PR_OPERATIONS if op in operations)
            lib_filter = strip_lib_prefix(clean_filter) if clean_filter else ""
            for delay_ms in delays_ms:
                for op in lib_ops:
                    targets.append(
                        SweepTarget(
                            module="lib",
                            filter_expr=lib_filter,
                            operation=op,
                            delay_ms=delay_ms,
                            phase=phase,
                            kind="lib",
                            timeout_s=lib_timeout_s,
                        )
                    )
        return targets

    if mode == "nightly":
        for delay_ms in delays_ms:
            for op in operations:
                if include_app:
                    if clean_filter:
                        mod = clean_filter.split("::", 1)[0]
                        targets.append(
                            SweepTarget(
                                module=mod,
                                filter_expr=clean_filter,
                                operation=op,
                                delay_ms=delay_ms,
                                phase=phase,
                                kind="app",
                            )
                        )
                    else:
                        if op == "store_results":
                            modules = (
                                store_results_modules
                                if store_results_modules is not None
                                else discover_app_modules_from_fs(ROOT)
                            )
                        else:
                            modules = NIGHTLY_SWEEP_TARGETS.get(op, ())
                        for mod in modules:
                            targets.append(
                                SweepTarget(
                                    module=mod,
                                    filter_expr=f"{mod}::",
                                    operation=op,
                                    delay_ms=delay_ms,
                                    phase=phase,
                                    kind="app",
                                )
                            )
                if include_lib:
                    lib_filter = strip_lib_prefix(clean_filter) if clean_filter else ""
                    targets.append(
                        SweepTarget(
                            module="lib",
                            filter_expr=lib_filter,
                            operation=op,
                            delay_ms=delay_ms,
                            phase=phase,
                            kind="lib",
                            timeout_s=lib_timeout_s,
                        )
                    )
        return targets

    raise ValueError(f"unsupported mode: {mode!r}")


def parse_cargo_test_output(output: str) -> list[tuple[str, str]]:
    """Extract deduplicated top-level `(scenario_name, raw_status)` pairs.

    Stops before libtest's `failures:` diagnostics section so replayed stdout
    from `isolated!` child processes is never double-counted or retried.
    """
    status_rank = {"ignored": 0, "ok": 1, "FAILED": 2}
    order: list[str] = []
    by_name: dict[str, str] = {}
    for raw_line in output.splitlines():
        stripped = raw_line.strip()
        if stripped == "failures:":
            break
        match = TEST_LINE_RE.match(stripped)
        if not match:
            continue
        name, status = match.group(1), match.group(2)
        if name not in by_name:
            order.append(name)
            by_name[name] = status
        elif status_rank.get(status, -1) > status_rank.get(by_name[name], -1):
            by_name[name] = status
    return [(name, by_name[name]) for name in order]


def load_hit_logs(
    log_dir: Path,
    operation: str | None = None,
    phase: str | None = None,
) -> tuple[list[dict], int]:
    """Load JSONL hit records from `log_dir`. Returns `(records, malformed_lines)`."""
    records: list[dict] = []
    malformed = 0
    if not log_dir.exists():
        return records, malformed

    paths = sorted(log_dir.glob("*.jsonl")) if log_dir.is_dir() else [log_dir]
    for path in paths:
        if not path.is_file():
            continue
        for raw_line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw_line.strip()
            if not line:
                continue
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                malformed += 1
                continue
            if not isinstance(record, dict):
                malformed += 1
                continue
            if operation and operation != "*" and record.get("operation") != operation:
                continue
            if phase and phase != "*" and record.get("phase") != phase:
                continue
            records.append(record)
    return records, malformed


def classify_target_run(
    target: SweepTarget,
    returncode: int,
    stdout: str,
    stderr: str,
    log_dir: Path,
    duration_s: float = 0.0,
    timed_out: bool = False,
) -> dict:
    """Classify each scenario and roll up target status from output + hit logs."""
    executed = parse_cargo_test_output(stdout + "\n" + stderr)
    hits, malformed_lines = load_hit_logs(log_dir, operation=target.operation, phase=target.phase)
    total_hits = len(hits)
    completed_hits = sum(1 for r in hits if r.get("outcome") == "completed")
    cancelled_hits = sum(1 for r in hits if r.get("outcome") == "cancelled")
    target_exercised = total_hits > 0

    hits_by_scenario: dict[str, list[dict]] = {}
    unattributed_hits: list[dict] = []
    for record in hits:
        scenario = record.get("scenario")
        if isinstance(scenario, str) and scenario:
            hits_by_scenario.setdefault(scenario, []).append(record)
        else:
            unattributed_hits.append(record)

    scenarios: list[dict] = []
    passed_covered = 0
    not_exercised = 0
    failed = 0
    ignored = 0

    for raw_scenario_name, raw_status in executed:
        if target.kind == "lib":
            scenario_name = f"{LIB_PREFIX}{raw_scenario_name}"
            # Unit tests run in one process without IPTV_TEST_SCENARIO, so hits
            # are unattributed during batch runs and only attributable to a
            # specific test during solo `--exact` reruns. Keep batch hits at
            # the target level so unexercised tests never trigger false
            # known-failure passing warnings.
            if target.exact:
                scenario_hits = hits
                exercised = target_exercised
            else:
                scenario_hits = hits_by_scenario.get(raw_scenario_name, [])
                exercised = len(scenario_hits) > 0
        else:
            scenario_name = raw_scenario_name
            scenario_hits = hits_by_scenario.get(scenario_name, [])
            exercised = len(scenario_hits) > 0
        completed = sum(1 for r in scenario_hits if r.get("outcome") == "completed")
        cancelled = sum(1 for r in scenario_hits if r.get("outcome") == "cancelled")
        phases = sorted({str(r["phase"]) for r in scenario_hits if "phase" in r})
        surfaces = sorted({int(r["surface"]) for r in scenario_hits if isinstance(r.get("surface"), int)})

        if raw_status == "ignored":
            ignored += 1
            status = "ignored"
            label = "ignored"
            covered = False
        elif raw_status == "FAILED":
            failed += 1
            status = "failed"
            label = "failed" if exercised else "failed (not exercised, 0 hits)"
            covered = exercised
        elif exercised:
            passed_covered += 1
            status = "passed"
            label = "passed (covered)"
            covered = True
        else:
            not_exercised += 1
            status = "not_exercised"
            label = "not exercised (0 hits)"
            covered = False

        scenarios.append({
            "scenario": scenario_name,
            "status": status,
            "label": label,
            "covered": covered,
            "exercised": exercised,
            "hits": len(scenario_hits),
            "completed_hits": completed,
            "cancelled_hits": cancelled,
            "phases": phases,
            "surfaces": surfaces,
        })

    # Never report a targeted seam run with zero delayed calls as a covered pass,
    # and mark failed runs with zero delayed calls as not exercised so they are
    # not blamed on the delayed operation.
    if timed_out:
        target_status = "failed"
        target_label = "failed (timed out)" if target_exercised else "failed (timed out, not exercised, 0 hits)"
    elif returncode != 0 or failed > 0:
        target_status = "failed"
        target_label = "failed" if target_exercised else "failed (not exercised, 0 hits)"
    elif not target_exercised or (target.kind != "lib" and passed_covered == 0 and not_exercised > 0):
        target_status = "not_exercised"
        target_label = "not exercised (0 hits)"
    else:
        target_status = "passed"
        target_label = "passed (covered)"

    result = target.to_dict()
    result.update({
        "status": target_status,
        "label": target_label,
        "exercised": target_exercised,
        "timed_out": timed_out,
        "returncode": returncode,
        "duration_s": round(duration_s, 3),
        "log_dir": str(log_dir),
        "total_hits": total_hits,
        "completed_hits": completed_hits,
        "cancelled_hits": cancelled_hits,
        "unattributed_hits": len(unattributed_hits),
        "malformed_log_lines": malformed_lines,
        "counts": {
            "executed": passed_covered + not_exercised + failed,
            "passed_covered": passed_covered,
            "not_exercised": not_exercised,
            "failed": failed,
            "ignored": ignored,
        },
        "scenarios": scenarios,
    })
    return result


def build_cargo_command(
    target: SweepTarget,
    test_threads: int | None = None,
) -> list[str]:
    cmd = [
        "cargo",
        "test",
        "--locked",
        "-p",
        "iptv-app",
        "--features",
        APP_TEST_FEATURES,
    ]
    if target.kind == "lib":
        cmd.extend(["--lib", "--"])
        if target.filter_expr:
            cmd.append(target.filter_expr)
    else:
        cmd.extend(["--test", "app", "--", target.filter_expr])
    if target.exact:
        cmd.append("--exact")
    cmd.append("--format=pretty")
    if test_threads is not None:
        cmd.append(f"--test-threads={test_threads}")
    return cmd


def build_target_env(
    target: SweepTarget,
    log_dir: Path,
    base_env: dict[str, str] | None = None,
) -> dict[str, str]:
    env = dict(os.environ if base_env is None else base_env)
    # Remove any inherited delay selectors so each target runs cleanly.
    for key in (
        "IPTV_TEST_BOUNDARY_DELAY",
        "IPTV_TEST_BOUNDARY_DELAY_SCENARIO",
        "IPTV_TEST_BOUNDARY_DELAY_SURFACE",
        "IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE",
        "IPTV_TEST_BOUNDARY_DELAY_SEED",
        PHASE_SELECTOR_ENV,
    ):
        env.pop(key, None)
    env[DELAY_MS_ENV] = str(target.delay_ms)
    env[OPERATION_SELECTOR_ENV] = target.operation
    env[LOG_ENV] = str(log_dir)
    if target.phase:
        env[PHASE_SELECTOR_ENV] = target.phase
    return env


def triage_target_failures(
    target_result: dict,
    log_root: Path,
    root: Path = ROOT,
    triage_delay_ms: int = TRIAGE_DELAY_MS,
    dry_run: bool = False,
    runner: Callable[[SweepTarget, Path, Path, int | None, bool], dict] | None = None,
    triage_cache: dict[tuple[str, str, int], dict] | None = None,
    lib_rerun_timeout_s: int = DEFAULT_LIB_RERUN_TIMEOUT_S,
) -> dict:
    """Re-run failed tests alone with `--exact`.

    For `--test app` targets, failures above `triage_delay_ms` (60 ms) are
    re-run alone at `triage_delay_ms`. For `--lib` targets, each failed unit
    test is always re-run alone at the target's own `delay_ms` (so 250 ms
    failures are confirmed and fail the nightly run, while shared-process
    interference is filtered out).
    """
    run_fn = run_target if runner is None else runner
    operation = target_result["operation"]
    delay_ms = int(target_result["delay_ms"])
    phase = target_result.get("phase")
    kind = target_result.get("kind", "app")
    effective_rerun_delay = delay_ms if kind == "lib" else triage_delay_ms
    triage_log_root = log_root / "triage" / f"from-{delay_ms}ms"

    for scenario in target_result["scenarios"]:
        if scenario["status"] != "failed":
            continue
        scenario_name = scenario["scenario"]
        cache_key = (operation, scenario_name, effective_rerun_delay)
        if triage_cache is not None and cache_key in triage_cache:
            scenario["triage"] = dict(triage_cache[cache_key])
            continue

        if kind == "lib":
            if target_result.get("exact"):
                triage = {
                    "delay_ms": delay_ms,
                    "status": "failed_at_triage_delay",
                    "rerun": False,
                    "exercised": scenario["exercised"],
                    "hits": scenario["hits"],
                }
                scenario["triage"] = triage
                if triage_cache is not None:
                    triage_cache[cache_key] = dict(triage)
                continue

            raw_name = strip_lib_prefix(scenario_name)
            rerun_target = SweepTarget(
                module="lib",
                filter_expr=raw_name,
                operation=operation,
                delay_ms=delay_ms,
                phase=phase,
                exact=True,
                kind="lib",
                timeout_s=lib_rerun_timeout_s,
            )
            rerun_result = run_fn(rerun_target, triage_log_root, root, 1, dry_run)
            rerun_failed = (
                rerun_result["returncode"] != 0
                or rerun_result["counts"]["failed"] > 0
                or rerun_result["status"] == "failed"
            )
            triage = {
                "delay_ms": delay_ms,
                "status": "failed_at_triage_delay" if rerun_failed else "passed_on_solo_rerun",
                "rerun": True,
                "exercised": rerun_result["exercised"],
                "hits": rerun_result["total_hits"],
                "duration_s": rerun_result["duration_s"],
                "timed_out": rerun_result.get("timed_out", False),
            }
            scenario["triage"] = triage
            if triage_cache is not None:
                triage_cache[cache_key] = dict(triage)
            continue

        if delay_ms <= triage_delay_ms:
            triage = {
                "delay_ms": delay_ms,
                "status": "failed_at_triage_delay",
                "rerun": False,
                "exercised": scenario["exercised"],
                "hits": scenario["hits"],
            }
            scenario["triage"] = triage
            if triage_cache is not None:
                triage_cache[cache_key] = dict(triage)
            continue

        module = scenario_name.split("::", 1)[0]
        rerun_target = SweepTarget(
            module=module,
            filter_expr=scenario_name,
            operation=operation,
            delay_ms=triage_delay_ms,
            phase=phase,
            exact=True,
            kind="app",
        )
        rerun_result = run_fn(rerun_target, triage_log_root, root, 1, dry_run)
        rerun_failed = (
            rerun_result["returncode"] != 0
            or rerun_result["counts"]["failed"] > 0
            or rerun_result["status"] == "failed"
        )
        triage = {
            "delay_ms": triage_delay_ms,
            "status": "failed_at_triage_delay" if rerun_failed else "passed_at_triage_delay",
            "rerun": True,
            "exercised": rerun_result["exercised"],
            "hits": rerun_result["total_hits"],
            "duration_s": rerun_result["duration_s"],
        }
        scenario["triage"] = triage
        if triage_cache is not None:
            triage_cache[cache_key] = dict(triage)

    return target_result


def summarize_results(
    mode: str,
    target_results: list[dict],
    changed_files: list[str] | None = None,
    known_failures: dict[tuple[str, str], str] | None = None,
    triage_delay_ms: int = TRIAGE_DELAY_MS,
) -> dict:
    known = known_failures or {}
    new_failures_at_triage: list[dict] = []
    known_failures_hit: list[dict] = []
    high_delay_only_failures: list[dict] = []
    known_failure_warnings: list[dict] = []

    seen_new: set[tuple[str, str]] = set()
    seen_known_hit: set[tuple[str, str]] = set()
    seen_high_only: set[tuple[str, str]] = set()
    passed_exercised_delay: dict[tuple[str, str], int] = {}
    failed_at_triage_keys: set[tuple[str, str]] = set()

    for target in target_results:
        op = target["operation"]
        delay_ms = int(target["delay_ms"])
        failed_scenarios_in_target = 0

        for scenario in target["scenarios"]:
            if scenario["status"] == "ignored":
                continue
            name = scenario["scenario"]
            key = (op, name)

            if scenario["status"] == "passed":
                # Passed with >= 1 matching seam hit (exercised).
                passed_exercised_delay[key] = delay_ms
                continue
            if scenario["status"] != "failed":
                # `not_exercised` (0 hits): never count as a passing known failure.
                continue
            failed_scenarios_in_target += 1

            triage = scenario.get("triage")
            if triage is None:
                # Default when triage wasn't run: treat as untriaged failure so
                # failures are never silently dropped.
                triage_status = "failed_at_triage_delay"
                triage_ms = min(delay_ms, triage_delay_ms)
                triage_exercised = scenario.get("exercised", scenario.get("hits", 0) > 0)
            else:
                triage_status = triage["status"]
                triage_ms = int(triage["delay_ms"])
                triage_exercised = bool(triage.get("exercised", False))

            if triage_status == "passed_on_solo_rerun":
                if triage_exercised:
                    passed_exercised_delay[key] = triage_ms
            elif triage_status == "passed_at_triage_delay":
                if triage_exercised:
                    passed_exercised_delay[key] = triage_ms
                if key not in seen_high_only:
                    seen_high_only.add(key)
                    high_delay_only_failures.append({
                        "operation": op,
                        "scenario": name,
                        "delay_ms": delay_ms,
                        "triage_delay_ms": triage_ms,
                        "exercised": bool(scenario.get("exercised", False)),
                    })
            else:
                failed_at_triage_keys.add(key)
                if key in known:
                    if key not in seen_known_hit:
                        seen_known_hit.add(key)
                        known_failures_hit.append({
                            "operation": op,
                            "scenario": name,
                            "issue": known[key],
                            "delay_ms": delay_ms,
                            "triage_delay_ms": triage_ms,
                            "exercised": triage_exercised,
                        })
                else:
                    if key not in seen_new:
                        seen_new.add(key)
                        new_failures_at_triage.append({
                            "operation": op,
                            "scenario": name,
                            "delay_ms": delay_ms,
                            "triage_delay_ms": triage_ms,
                            "exercised": triage_exercised,
                        })

        # Always record a target-level failure when a target timed out (even if
        # earlier tests already printed FAILED), or when it exited non-zero
        # without reporting any individual FAILED scenarios.
        if target.get("timed_out") or (target["returncode"] != 0 and failed_scenarios_in_target == 0):
            label = f"lib:{target['filter'] or 'all'}" if target.get("kind") == "lib" else target["filter"]
            sentinel = f"<target:{label}>"
            key = (op, sentinel)
            if key not in seen_new:
                seen_new.add(key)
                new_failures_at_triage.append({
                    "operation": op,
                    "scenario": sentinel,
                    "delay_ms": delay_ms,
                    "triage_delay_ms": delay_ms,
                    "returncode": target["returncode"],
                    "timed_out": bool(target.get("timed_out", False)),
                    "untriaged": True,
                    "exercised": bool(target.get("exercised", False)),
                })

    # If a scenario failed at triage delay in any target, keep it out of
    # high_delay_only_failures so it is never reported in both buckets.
    if failed_at_triage_keys:
        high_delay_only_failures = [
            item
            for item in high_delay_only_failures
            if (item["operation"], item["scenario"]) not in failed_at_triage_keys
        ]

    for (op, name), issue in sorted(known.items()):
        key = (op, name)
        if key in passed_exercised_delay and key not in failed_at_triage_keys:
            known_failure_warnings.append({
                "operation": op,
                "scenario": name,
                "issue": issue,
                "delay_ms": passed_exercised_delay[key],
            })

    summary = {
        "targets_total": len(target_results),
        "targets_passed": sum(1 for t in target_results if t["status"] == "passed"),
        "targets_not_exercised": sum(1 for t in target_results if t["status"] == "not_exercised"),
        "targets_failed": sum(1 for t in target_results if t["status"] == "failed"),
        "scenarios_executed": sum(t["counts"]["executed"] for t in target_results),
        "scenarios_passed_covered": sum(t["counts"]["passed_covered"] for t in target_results),
        "scenarios_not_exercised": sum(t["counts"]["not_exercised"] for t in target_results),
        "scenarios_failed": sum(t["counts"]["failed"] for t in target_results),
        "new_failures_at_60ms": len(new_failures_at_triage),
        "known_failures_at_60ms": len(known_failures_hit),
        "high_delay_only_failures": len(high_delay_only_failures),
        "known_failure_warnings": len(known_failure_warnings),
        "total_hits": sum(t["total_hits"] for t in target_results),
        "completed_hits": sum(t["completed_hits"] for t in target_results),
        "cancelled_hits": sum(t["cancelled_hits"] for t in target_results),
    }
    return {
        "schema_version": 2,
        "mode": mode,
        "triage_delay_ms": triage_delay_ms,
        "changed_files": list(changed_files or []),
        "summary": summary,
        "new_failures_at_60ms": new_failures_at_triage,
        "known_failures_at_60ms": known_failures_hit,
        "high_delay_only_failures": high_delay_only_failures,
        "known_failure_warnings": known_failure_warnings,
        "targets": target_results,
    }


def render_markdown_summary(report: dict) -> str:
    mode = report["mode"]
    summary = report["summary"]
    targets = report["targets"]
    triage_ms = report.get("triage_delay_ms", TRIAGE_DELAY_MS)
    lines = [f"## Boundary Delay Sweep (`{mode}`)", ""]

    if not targets:
        if mode == "pr":
            lines.append("No boundary-delay scenarios affected by changed files.")
        else:
            lines.append("No boundary-delay sweep targets selected.")
        lines.append("")
        return "\n".join(lines)

    lines.extend([
        f"- **Targets:** {summary['targets_total']} total "
        f"({summary['targets_passed']} passed (covered), "
        f"{summary['targets_not_exercised']} not exercised (0 hits), "
        f"{summary['targets_failed']} failed)",
        f"- **Scenarios:** {summary['scenarios_executed']} executed "
        f"({summary['scenarios_passed_covered']} passed (covered), "
        f"{summary['scenarios_not_exercised']} not exercised (0 hits), "
        f"{summary['scenarios_failed']} failed)",
        f"- **Triage ({triage_ms} ms):** {summary['new_failures_at_60ms']} new failure(s), "
        f"{summary['known_failures_at_60ms']} known failure(s), "
        f"{summary['high_delay_only_failures']} high-delay-only failure(s), "
        f"{summary['known_failure_warnings']} passing known-failure warning(s)",
        f"- **Seam hits:** {summary['total_hits']} total "
        f"({summary['completed_hits']} completed, {summary['cancelled_hits']} cancelled)",
        "",
        "| Module / Filter | Operation | Delay (ms) | Status | Passed (covered) | Not exercised (0 hits) | Failed | Hits | Duration (s) |",
        "| --- | --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |",
    ])

    for target in targets:
        counts = target["counts"]
        display_filter = (
            f"lib::{target['filter']}" if target.get("kind") == "lib" else target["filter"]
        )
        lines.append(
            f"| `{display_filter}` | `{target['operation']}` | {target['delay_ms']} | "
            f"{target['label']} | {counts['passed_covered']} | {counts['not_exercised']} | "
            f"{counts['failed']} | {target['total_hits']} | {target['duration_s']:.1f} |"
        )

    new_failures = report.get("new_failures_at_60ms", [])
    if new_failures:
        lines.extend(["", f"### New failures at {triage_ms} ms (fail the job)", ""])
        for item in new_failures:
            note = "" if item.get("exercised", True) else " — **not exercised** (0 delayed calls)"
            if item.get("untriaged"):
                detail = f"exited {item.get('returncode', '?')} without FAILED line (untriaged)"
            elif item["delay_ms"] == item["triage_delay_ms"]:
                detail = f"failed at {item['delay_ms']} ms"
            else:
                detail = f"confirmed at {item['triage_delay_ms']} ms"
            lines.append(
                f"- `{item['scenario']}` (`{item['operation']}` @ {item['delay_ms']} ms, {detail}){note}"
            )

    known_hits = report.get("known_failures_at_60ms", [])
    if known_hits:
        lines.extend(["", f"### Known failures at {triage_ms} ms", ""])
        for item in known_hits:
            note = "" if item.get("exercised", True) else " — **not exercised** (0 delayed calls)"
            lines.append(
                f"- `{item['scenario']}` (`{item['operation']}` @ {item['delay_ms']} ms, "
                f"{item['issue']}){note}"
            )

    high_only = report.get("high_delay_only_failures", [])
    if high_only:
        lines.extend(["", f"### Failures only at higher delay (passed at {triage_ms} ms)", ""])
        for item in high_only:
            note = "" if item.get("exercised", True) else " — **not exercised** (0 delayed calls)"
            lines.append(
                f"- `{item['scenario']}` (`{item['operation']}` @ {item['delay_ms']} ms only; "
                f"passed at {item['triage_delay_ms']} ms){note}"
            )

    warnings = report.get("known_failure_warnings", [])
    if warnings:
        lines.extend(["", "### Warnings: known failures that passed", ""])
        for item in warnings:
            passed_ms = item.get("delay_ms", triage_ms)
            lines.append(
                f"- WARNING: `{item['scenario']}` (`{item['operation']}`, {item['issue']}) "
                f"passed at {passed_ms} ms — consider removing it from the known-failures list"
            )

    not_exercised_targets = [t for t in targets if not t.get("exercised", False)]
    if not_exercised_targets:
        lines.extend(["", "### Not exercised (0 delayed calls)", ""])
        for target in not_exercised_targets:
            display_filter = (
                f"lib::{target['filter']}" if target.get("kind") == "lib" else target["filter"]
            )
            if target["status"] == "failed":
                lines.append(
                    f"- `{display_filter}` (`{target['operation']}` @ {target['delay_ms']} ms): "
                    "failed with **0 delayed calls** (not exercised; do not blame this operation)"
                )
            else:
                lines.append(
                    f"- `{display_filter}` (`{target['operation']}` @ {target['delay_ms']} ms): "
                    "0 delayed calls recorded (reported as **not exercised**, never a covered pass)"
                )

    lines.append("")
    return "\n".join(lines)


def emit_github_warnings(report: dict) -> None:
    if os.environ.get("GITHUB_ACTIONS", "").lower() != "true":
        return
    for item in report.get("known_failure_warnings", []):
        print(
            f"::warning::Known boundary-delay failure passed: "
            f"{item['operation']} {item['scenario']} ({item['issue']})"
        )


def prebuild_app_harness(
    root: Path = ROOT,
    include_app: bool = True,
    include_lib: bool = False,
) -> int:
    cmd = [
        "cargo",
        "test",
        "--locked",
        "-p",
        "iptv-app",
        "--features",
        APP_TEST_FEATURES,
    ]
    if include_app:
        cmd.extend(["--test", "app"])
    if include_lib:
        cmd.append("--lib")
    if not include_app and not include_lib:
        return 0
    cmd.append("--no-run")
    proc = subprocess.run(cmd, cwd=root)
    return proc.returncode


def _decode_output(data: bytes | str | None) -> str:
    if data is None:
        return ""
    if isinstance(data, bytes):
        return data.decode("utf-8", errors="replace")
    return data


def _run_with_process_group_timeout(
    cmd: list[str],
    cwd: Path,
    env: dict[str, str],
    timeout_s: int,
) -> tuple[int, str, str, bool]:
    """Run `cmd` in its own process group so a timeout kills child test binaries too."""
    if os.name != "posix":
        try:
            proc = subprocess.run(
                cmd, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout_s
            )
            return proc.returncode, proc.stdout, proc.stderr, False
        except subprocess.TimeoutExpired as exc:
            return 124, _decode_output(exc.stdout), _decode_output(exc.stderr), True

    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    try:
        stdout, stderr = proc.communicate(timeout=timeout_s)
        return proc.returncode, stdout, stderr, False
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            stdout, stderr = proc.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            stdout, stderr = proc.communicate()
        return 124, _decode_output(stdout), _decode_output(stderr), True


def run_target(
    target: SweepTarget,
    log_root: Path,
    root: Path = ROOT,
    test_threads: int | None = None,
    dry_run: bool = False,
) -> dict:
    log_dir = log_root / target.slug()
    log_dir.mkdir(parents=True, exist_ok=True)
    # Remove stale hit logs from any previous run into the same directory so
    # 0-hit runs can never inherit hits from an earlier invocation.
    for old_log in log_dir.glob("*.jsonl"):
        old_log.unlink(missing_ok=True)
    if dry_run:
        return classify_target_run(target, 0, "", "", log_dir, duration_s=0.0)

    cmd = build_cargo_command(target, test_threads=test_threads)
    env = build_target_env(target, log_dir)
    started = time.monotonic()
    if target.timeout_s is not None and subprocess.run is _ORIG_SUBPROCESS_RUN:
        returncode, stdout, stderr, timed_out = _run_with_process_group_timeout(
            cmd, cwd=root, env=env, timeout_s=target.timeout_s
        )
        duration = time.monotonic() - started
    else:
        run_kwargs: dict = {
            "cwd": root,
            "env": env,
            "capture_output": True,
            "text": True,
        }
        if target.timeout_s is not None:
            run_kwargs["timeout"] = target.timeout_s
        try:
            proc = subprocess.run(cmd, **run_kwargs)
            duration = time.monotonic() - started
            returncode = proc.returncode
            stdout = proc.stdout
            stderr = proc.stderr
            timed_out = False
        except subprocess.TimeoutExpired as exc:
            duration = time.monotonic() - started
            returncode = 124
            stdout = _decode_output(exc.stdout)
            stderr = _decode_output(exc.stderr)
            timed_out = True
    if returncode != 0:
        (log_dir / "stdout.log").write_text(stdout, encoding="utf-8")
        (log_dir / "stderr.log").write_text(stderr, encoding="utf-8")
    return classify_target_run(
        target,
        returncode=returncode,
        stdout=stdout,
        stderr=stderr,
        log_dir=log_dir,
        duration_s=duration,
        timed_out=timed_out,
    )


def write_summary(markdown: str, summary_out: Path | None = None) -> None:
    if summary_out is not None:
        summary_out.parent.mkdir(parents=True, exist_ok=True)
        summary_out.write_text(markdown, encoding="utf-8")
    gh_summary = os.environ.get("GITHUB_STEP_SUMMARY", "").strip()
    if gh_summary:
        with Path(gh_summary).open("a", encoding="utf-8") as handle:
            handle.write(markdown)
            if not markdown.endswith("\n"):
                handle.write("\n")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run iptv-app integration scenarios under boundary delays and verify seam hit coverage."
    )
    parser.add_argument(
        "--mode",
        choices=("nightly", "pr"),
        default="nightly",
        help="Sweep mode: 'nightly' sweeps configured seams; 'pr' maps changed files to affected modules.",
    )
    parser.add_argument(
        "--operation",
        "--operations",
        dest="operations",
        default="all",
        help="Comma-separated operation seam(s) or 'all' (default: all).",
    )
    parser.add_argument(
        "--delay-ms",
        default=str(DEFAULT_DELAY_MS),
        help="Delay in milliseconds, or comma-separated list (default: 250).",
    )
    parser.add_argument(
        "--triage-delay-ms",
        type=int,
        default=TRIAGE_DELAY_MS,
        help="Delay in milliseconds for solo re-runs of failed tests (default: 60).",
    )
    parser.add_argument(
        "--known-failures",
        default=str(DEFAULT_KNOWN_FAILURES_PATH),
        help="Path to the known-failures list (<operation> <scenario> <#issue>).",
    )
    parser.add_argument(
        "--shard",
        default="",
        help="Optional 1-based shard selector '<index>/<total>' to split large sweeps across jobs.",
    )
    parser.add_argument(
        "--phase",
        default="",
        help="Optional IPTV_TEST_BOUNDARY_DELAY_PHASE filter.",
    )
    parser.add_argument(
        "--target-kind",
        choices=("auto", "app", "lib", "all"),
        default="auto",
        help="Target kind to sweep: 'app' (--test app), 'lib' (--lib), 'all', or 'auto' (all in pr, app in nightly).",
    )
    parser.add_argument(
        "--lib-timeout-s",
        type=int,
        default=DEFAULT_LIB_TIMEOUT_S,
        help=f"Per-target timeout in seconds for --lib sweeps (default: {DEFAULT_LIB_TIMEOUT_S}).",
    )
    parser.add_argument(
        "--lib-rerun-timeout-s",
        type=int,
        default=DEFAULT_LIB_RERUN_TIMEOUT_S,
        help=f"Solo --exact rerun timeout in seconds for failed --lib tests (default: {DEFAULT_LIB_RERUN_TIMEOUT_S}).",
    )
    parser.add_argument(
        "--filter",
        default="",
        help="Optional module or scenario filter passed to `iptv-app --test app` or `--lib` (prefix with `lib::`).",
    )
    parser.add_argument(
        "--changed-files",
        nargs="*",
        default=None,
        help="Explicit list of changed repo-relative paths (for --mode pr).",
    )
    parser.add_argument(
        "--base-ref",
        default="",
        help="Git base ref to diff against HEAD when --changed-files is not given (for --mode pr).",
    )
    parser.add_argument(
        "--log-dir",
        default="",
        help="Directory to store per-target JSONL hit logs (default: temporary directory).",
    )
    parser.add_argument(
        "--json-out",
        default="",
        help="Optional path to write the structured JSON sweep report.",
    )
    parser.add_argument(
        "--summary-out",
        default="",
        help="Optional path to write the Markdown summary (in addition to $GITHUB_STEP_SUMMARY).",
    )
    parser.add_argument(
        "--test-threads",
        type=int,
        default=None,
        help="Optional --test-threads value passed to libtest.",
    )
    parser.add_argument(
        "--plan-only",
        action="store_true",
        help="Print the planned target JSON and exit without building or running tests.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Do not invoke Cargo; generate empty target reports for pipeline verification.",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="Skip the initial `cargo test --no-run` prebuild step.",
    )
    parser.add_argument(
        "--report-only",
        action="store_true",
        help="Always exit 0 after writing reports, even if new failures occur at 60 ms.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    try:
        args = parse_args(argv)
        delays_ms = parse_delay_list(args.delay_ms)
        operations = parse_operations(args.operations, args.mode)
        shard = parse_shard(args.shard)
        known_path = Path(args.known_failures) if args.known_failures else None
        known_failures = load_known_failures(known_path)
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2

    changed_files: list[str] = []
    if args.mode == "pr":
        if args.changed_files is not None:
            for item in args.changed_files:
                for piece in re.split(r"[\n,]", item):
                    cleaned = normalize_repo_path(piece)
                    if cleaned:
                        changed_files.append(cleaned)
        elif args.base_ref:
            try:
                changed_files = changed_files_from_git(args.base_ref)
            except RuntimeError as err:
                print(f"error: {err}", file=sys.stderr)
                return 2

    phase = args.phase.strip() or None

    if args.plan_only:
        targets = shard_targets(
            build_targets(
                mode=args.mode,
                delays_ms=delays_ms,
                operations=operations,
                changed_files=changed_files,
                filter_expr=args.filter,
                phase=phase,
                target_kind=args.target_kind,
                lib_timeout_s=args.lib_timeout_s,
            ),
            shard,
        )
        plan_payload = {
            "mode": args.mode,
            "changed_files": changed_files,
            "target_count": len(targets),
            "targets": [t.to_dict() for t in targets],
        }
        print(json.dumps(plan_payload, indent=2))
        if not targets:
            report = summarize_results(
                args.mode,
                [],
                changed_files=changed_files,
                known_failures=known_failures,
                triage_delay_ms=args.triage_delay_ms,
            )
            markdown = render_markdown_summary(report)
            write_summary(markdown, Path(args.summary_out) if args.summary_out else None)
            if args.json_out:
                out_path = Path(args.json_out)
                out_path.parent.mkdir(parents=True, exist_ok=True)
                out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 0

    if args.mode == "pr":
        targets = shard_targets(
            build_targets(
                mode=args.mode,
                delays_ms=delays_ms,
                operations=operations,
                changed_files=changed_files,
                filter_expr=args.filter,
                phase=phase,
                target_kind=args.target_kind,
                lib_timeout_s=args.lib_timeout_s,
            ),
            shard,
        )
        needs_app = any(t.kind == "app" for t in targets)
        needs_lib = any(t.kind == "lib" for t in targets)
        if targets and not args.dry_run and not args.skip_build:
            build_rc = prebuild_app_harness(include_app=needs_app, include_lib=needs_lib)
            if build_rc != 0:
                print(
                    f"error: failed to build iptv-app test harness (exit {build_rc})",
                    file=sys.stderr,
                )
                return 0 if args.report_only else build_rc
    else:
        filter_is_lib = args.filter.strip().startswith(LIB_PREFIX)
        effective_kind = args.target_kind
        if effective_kind == "auto":
            effective_kind = "lib" if filter_is_lib else "app"
        needs_app = effective_kind in ("app", "all") and not filter_is_lib
        needs_lib = effective_kind in ("lib", "all") and (
            not args.filter.strip() or filter_is_lib or effective_kind == "lib"
        )

        if not args.dry_run and not args.skip_build:
            build_rc = prebuild_app_harness(include_app=needs_app, include_lib=needs_lib)
            if build_rc != 0:
                print(
                    f"error: failed to build iptv-app test harness (exit {build_rc})",
                    file=sys.stderr,
                )
                return 0 if args.report_only else build_rc

        store_results_modules: tuple[str, ...] | None = None
        if (
            needs_app
            and "store_results" in operations
            and not args.filter.strip()
            and not args.dry_run
        ):
            try:
                store_results_modules = list_app_scenario_modules()
            except RuntimeError as err:
                print(f"error: {err}", file=sys.stderr)
                return 0 if args.report_only else 2

        targets = shard_targets(
            build_targets(
                mode=args.mode,
                delays_ms=delays_ms,
                operations=operations,
                changed_files=changed_files,
                filter_expr=args.filter,
                phase=phase,
                store_results_modules=store_results_modules,
                target_kind=args.target_kind,
                lib_timeout_s=args.lib_timeout_s,
            ),
            shard,
        )

    if not targets:
        report = summarize_results(
            args.mode,
            [],
            changed_files=changed_files,
            known_failures=known_failures,
            triage_delay_ms=args.triage_delay_ms,
        )
        markdown = render_markdown_summary(report)
        print(markdown)
        write_summary(markdown, Path(args.summary_out) if args.summary_out else None)
        if args.json_out:
            out_path = Path(args.json_out)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 0

    temp_dir: tempfile.TemporaryDirectory[str] | None = None
    if args.log_dir:
        log_root = Path(args.log_dir)
        log_root.mkdir(parents=True, exist_ok=True)
    else:
        temp_dir = tempfile.TemporaryDirectory(prefix="patina-boundary-delay-")
        log_root = Path(temp_dir.name)

    try:
        results = []
        triage_cache: dict[tuple[str, str, int], dict] = {}
        for target in targets:
            result = run_target(
                target,
                log_root=log_root,
                test_threads=args.test_threads,
                dry_run=args.dry_run,
            )
            if result["status"] == "failed" and not args.dry_run:
                triage_target_failures(
                    result,
                    log_root=log_root,
                    triage_delay_ms=args.triage_delay_ms,
                    triage_cache=triage_cache,
                    lib_rerun_timeout_s=args.lib_rerun_timeout_s,
                )
            results.append(result)
    finally:
        if temp_dir is not None:
            temp_dir.cleanup()

    report = summarize_results(
        args.mode,
        results,
        changed_files=changed_files,
        known_failures=known_failures,
        triage_delay_ms=args.triage_delay_ms,
    )
    markdown = render_markdown_summary(report)
    print(markdown)
    emit_github_warnings(report)
    write_summary(markdown, Path(args.summary_out) if args.summary_out else None)
    if args.json_out:
        out_path = Path(args.json_out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.report_only:
        return 0
    return 1 if report["summary"]["new_failures_at_60ms"] > 0 else 0


if __name__ == "__main__":
    raise SystemExit(main())
