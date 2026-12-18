#!/usr/bin/env python3
"""Shared Rust checks; wrappers retain platform setup and native-only checks.

`list --json` exposes the exact argv plan without running Cargo. Commands run
in the repository root with inherited output/environment and stop on failure.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
PORTABLE = (
    "iptv-core", "iptv-presentation", "iptv-nav", "iptv-settings", "iptv-epg", "iptv-providers",
    "iptv-guide", "iptv-import", "iptv-search", "iptv-library",
)
REPAIR = "guide_repair::tests::repair_analysis_on_100k_channels_and_1k_groups_keeps_display_lane_responsive"
INSPECTION = "foundation_inspection::a_hundred_thousand_channel_analysis_keeps_display_reads_responsive"
LATENCY = "store_latency::guide_input_stays_under_budget_while_the_database_writer_is_locked"
BUSY_READER = "store_latency::a_store_read_does_not_wait_for_a_busy_writer"
GTK_LIFECYCLE = "native_gtk_player_shares_pip_frames_and_recreates_only_after_context_loss"
GTK_BACK_INPUT = "native_back_keys_and_button_go_back_in_the_main_window"
WAYLAND_CADENCE = "native_wayland_video_keeps_up_with_60hz_presentation"
COVERAGE_FEATURES = "iptv-runtime/test-support,iptv-app/test-support"
WASM_CLIPPY = ("cargo", "clippy", "--locked", "--target", "wasm32-unknown-unknown", "--", "-D", "warnings")
PERFORMANCE_HARNESSES = {"app", "native_player"}
# CI can run the plan as two parallel parts. The app part owns iptv-app's two
# integration harnesses and everything that reuses them, plus the browser
# application-stack lints to even out the two jobs; the core part runs every
# other check. Together they run exactly the full plan. Listed in plan order.
PARTS = ("app", "core")
APP_HARNESSES = ("app", "native_player")
# libtest runs one test per core by default, so the 3-core macOS runner ran only
# 3 of the harness's 6 scenario processes (IPTV_RS_TEST_JOBS) at once. The
# scenarios mostly wait on the app, not the CPU: on an M5 the suite took 672 s
# at 3 threads and 369 s at 6, using about 300 CPU-seconds either way.
# Keep the hosted macOS scenario cap in ci.yml in sync with this thread count.
MACOS_APP_TEST_THREADS = 12
# The 4-core Windows runner likewise kept only 4 scenarios running (#564). This
# matches the harness's default scenario cap, which windows.yml does not override.
WINDOWS_APP_TEST_THREADS = 6
# The 4-CPU Linux runner capped the same suite at 4 scenarios of IPTV_RS_TEST_JOBS (6). The app-tests
# step alone runs 6 libtest threads; the library tests in core-tests keep libtest's default.
LINUX_APP_TEST_THREADS = 6
APP_TEST_THREADS = {"linux": LINUX_APP_TEST_THREADS, "macos": MACOS_APP_TEST_THREADS,
                    "windows": WINDOWS_APP_TEST_THREADS}
# Measured on the last 40 PR runs (2026-12-18), medians: core 23.8 min (p90 29.0), app 15.3 min (p90 18.4).
# Core spent 10.2 min in core-tests and about 8 min in the steps below; the app part moves them
# to even out the jobs (store-wasm-* 1.7, app-build 1.6, runtime-portable-tests 0.4, rustdoc 0.4 min).
# The four lints below average about 40 s.
APP_STACK_LINTS = ("runtime-wasm", "app-wasm", "web-adapters-wasm", "tizen-nsh-wasm")
STORE_WASM_STEPS = ("store-wasm-check", "store-wasm-clippy", "store-wasm-tests")
# What the macOS parts move: the steps above only exist in the Linux plan, and macOS keeps app-build in core.
MACOS_APP_PART_STEPS = ("app-tests", *APP_STACK_LINTS, "busy-guide-navigation", "busy-store-reader",
                        "native-gtk-lifecycle", "native-gtk-back-input")
# Windows' full tier splits like macOS's, but its app part also ends with the app build, which
# windows.yml's icon check needs; the native tier's parts are built by hand below.
WINDOWS_APP_PART_STEPS = (*MACOS_APP_PART_STEPS[:1], "busy-guide-navigation", "busy-store-reader", "app-build")
# Linux, in plan order. app-build stays the last step: test-support builds must never replace the final
# production configuration.
APP_PART_STEPS = ("app-tests", *STORE_WASM_STEPS, *APP_STACK_LINTS, "runtime-portable-tests", "busy-guide-navigation",
                  "busy-store-reader", "workspace-rustdoc", "native-gtk-lifecycle", "native-gtk-back-input", "app-build")
HARNESS_STEPS = ("workspace-tests", "app-tests")
# Source-scanning tests inspect repository files and have no host-specific code;
# run them on Linux only (and skip them in coverage).
SOURCE_SCAN_SKIPS = ("architecture::", "catalog_lint::")


def workspace_crates(root=ROOT):
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    crates = tuple(
        tomllib.loads((root / member / "Cargo.toml").read_text(encoding="utf-8"))["package"]["name"]
        for member in manifest["workspace"]["members"]
    )
    # Coverage consumes these identifiers as whitespace-separated argv, never
    # shell code. Reject unexpected identifiers instead of changing its scope.
    if any(not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*", crate) for crate in crates):
        raise ValueError("workspace package names must be plain Cargo identifiers")
    if len(crates) != len(set(crates)):
        raise ValueError("workspace package names must be unique")
    return crates


def package_args(crates):
    return [argument for crate in crates for argument in ("-p", crate)]


def _members(root):
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    return [path for pattern in manifest["workspace"]["members"]
            for path in sorted(root.glob(pattern)) if (path / "Cargo.toml").is_file()]


def _enabled_features(package):
    """The package's own features the plan enables: default, plus test support, transitively."""
    plan_features = {}
    for feature in COVERAGE_FEATURES.split(","):
        crate, name = feature.split("/")
        plan_features.setdefault(crate, set()).add(name)
    features = package.get("features", {})
    pending = ["default", *plan_features.get(package["package"]["name"], ())]
    enabled = set()
    while pending:
        feature = pending.pop()
        if feature not in enabled:
            enabled.add(feature)
            # Only the package's own features; `dep:` and `crate/feature` entries enable other crates.
            pending.extend(item for item in features.get(feature, ()) if ":" not in item and "/" not in item)
    return enabled


def _tested_targets(root, kind):
    """Names of the `kind` ("test" or "bin") targets `cargo test --tests` builds for the plan.

    Follows Cargo's discovery: explicit targets, then auto-discovered files not
    already claimed by one (by path or name). An explicit target with
    `test = false`, or whose required features the plan leaves off, is skipped,
    as --tests skips it rather than failing.
    """
    names = set()
    for member in _members(root):
        package = tomllib.loads((member / "Cargo.toml").read_text(encoding="utf-8"))
        enabled = _enabled_features(package)
        claimed_paths, claimed_names = set(), set()
        for target in package.get(kind, []):
            claimed_names.add(target["name"])
            if target.get("path"):
                claimed_paths.add((member / target["path"]).resolve())
            if target.get("test", True) and set(target.get("required-features", ())) <= enabled:
                names.add(target["name"])
        if kind == "test" and package["package"].get("autotests", True):
            found = [(path.stem, path) for path in (member / "tests").glob("*.rs")]
            found += [(path.parent.name, path) for path in (member / "tests").glob("*/main.rs")]
        elif kind == "bin" and package["package"].get("autobins", True):
            main = member / "src/main.rs"
            found = [(package["package"]["name"], main)] if main.is_file() else []
            found += [(path.stem, path) for path in (member / "src/bin").glob("*.rs")]
            found += [(path.parent.name, path) for path in (member / "src/bin").glob("*/main.rs")]
        else:
            found = []
        names.update(name for name, path in found
                     if name not in claimed_names and path.resolve() not in claimed_paths)
    return sorted(names)


def integration_tests(root=ROOT):
    """Names of the integration test targets `cargo test --tests` builds for the plan."""
    names = _tested_targets(root, "test")
    if not set(APP_HARNESSES) <= set(names):
        raise ValueError("the app part's integration harnesses are missing")
    return names


def tested_binaries(root=ROOT):
    """Names of the binary targets whose unit tests `cargo test --tests` runs.

    Named one by one: `--bins` would also build binaries marked `test = false`.
    """
    return _tested_targets(root, "bin")


def step(name, *argv):
    return {"name": name, "argv": list(argv)}


def plan(root=ROOT, release=False, tier="full", host="linux", test_threads=None, skip_app_build=False, part=None,
         app_tests=False):
    if tier not in ("pr", "full", "native") or host not in ("linux", "macos", "windows"):
        raise ValueError("unsupported validation tier or host")
    if app_tests and (tier != "native" or host != "macos"):
        # Windows' native tier always runs the harnesses; full tiers run them in workspace-tests.
        raise ValueError("--app-tests selects the macOS native tier's application harnesses")
    if part is not None and (part not in PARTS or (tier == "native" and host != "windows")):
        raise ValueError("plan parts split the pr, full and Windows native tiers only")
    workspace = package_args(workspace_crates(root))
    test_args = ["--locked", "--features", COVERAGE_FEATURES, *workspace]
    app_build = step("app-build", "cargo", "build", "--locked", "-p", "iptv-app", "--timings",
                     *(["--release"] if release else []))
    app_build_steps = [] if skip_app_build else [app_build]
    # Every tier lints every target with warnings denied: a plain `cargo check`
    # let a test field only Linux reads pass the macOS and Windows PR runs and
    # then fail master's clippy (#536, #537). Clippy costs about what check did.
    workspace_clippy = step("workspace-clippy", "cargo", "clippy", "--locked", "--workspace", "--all-targets",
                            "--features", COVERAGE_FEATURES, "--", "-D", "warnings")
    source_skips = [argument for module in SOURCE_SCAN_SKIPS
                    for argument in ("--skip", module)] if host != "linux" else []
    if tier == "native":
        core_steps = [
            workspace_clippy,
            step("native-player-tests", "cargo", "test", "--locked", "--timings", "-p", "iptv-player-mpv", "--lib",
                 "--", "--format=pretty"),
            *([step("windows-updater-tests", "cargo", "test", "--locked", "--timings",
                    "-p", "iptv-runtime", "--features", "test-support", "--lib", "app_updates::windows::tests", "--", "--format=pretty")]
              if host == "windows" else []),
        ]
        if part == "core":
            return core_steps
        app_steps = [
            # Platform bugs in the app's journeys (open handles, paths, the
            # macOS menus) show only when they run, so Windows PRs always run
            # them, and macOS PRs whose change can reach them (validation-plan.py).
            *([step(f"{host}-app-tests", "cargo", "test", "--locked", "--features", COVERAGE_FEATURES,
                    *workspace,
                    *[argument for name in APP_HARNESSES for argument in ("--test", name)],
                    "--timings", "--", "--format=pretty", *source_skips,
                    *(("--test-threads", str(APP_TEST_THREADS[host])) if host in APP_TEST_THREADS else ()))]
              if host == "windows" or app_tests else []),
            *app_build_steps,
        ]
        return app_steps if part == "app" else [*core_steps, *app_steps]
    memory = [argument for module in ("catalog_stream_memory::", "epg_memory::", "epg_stream_memory::")
              for argument in ("--skip", module)] if tier == "pr" else []
    workspace_test_options = ["--format=pretty", *memory, *source_skips]
    if test_threads is not None:
        workspace_test_options.extend(("--test-threads", str(test_threads)))
    app_test_options = list(workspace_test_options)
    if test_threads is None and host == "linux" and part is not None:
        # Only the scenario harnesses: libtest's one thread per core kept 4 of the 6 scenarios running.
        app_test_options.extend(("--test-threads", str(APP_TEST_THREADS[host])))
    if part is None:
        # One feature-unified graph, without linking the examples Clippy checks.
        tests = [step("workspace-tests", "cargo", "test", *test_args, "--tests", "--timings",
                      "--", *workspace_test_options)]
    else:
        # The same packages and features as --tests, so both parts build one
        # dependency graph; only the selected test targets differ.
        others = [argument for name in integration_tests(root) if name not in APP_HARNESSES
                  for argument in ("--test", name)]
        harnesses = [argument for name in APP_HARNESSES for argument in ("--test", name)]
        binaries = [argument for name in tested_binaries(root) for argument in ("--bin", name)]
        tests = [
            step("app-tests", "cargo", "test", *test_args, *harnesses, "--timings", "--", *app_test_options),
            step("core-tests", "cargo", "test", *test_args, "--lib", *binaries, *others, "--timings",
                 "--", *workspace_test_options),
        ]
    steps = [
        # Credential tests use this graph without the workspace's test features.
        step("app-lib-without-test-support", "cargo", "test", "--locked", "-p", "iptv-app",
             "--lib", "--no-default-features", "--no-run"),
        workspace_clippy,
        *tests,
        step("repair-display-independence", "cargo", "test", *test_args,
             "--lib", REPAIR, "--", "--ignored", "--exact", "--format=pretty"),
        step("inspection-display-budget", "cargo", "test", *test_args,
             "--test", "it", INSPECTION, "--", "--ignored", "--exact", "--format=pretty"),
    ]
    steps.extend(
        step(f"wasm-{crate}", "cargo", "build", "--locked", "-p", crate, "--target", "wasm32-unknown-unknown")
        for crate in PORTABLE if host == "linux"
    )
    if host == "linux":
        # The Tizen host's core; its TV artifact is built by hosts/tizen/build.sh.
        steps.append(step("web-core-wasm", "cargo", "build", "--locked", "-p", "iptv-web",
                          "--target", "wasm32-unknown-unknown"))
        # The SQLite store's browser build: its tests compile for wasm32, then
        # run in Node (needs a clang with the wasm32 target, and Node).
        steps.append(step("store-wasm-check", "cargo", "check", "--locked", "-p", "iptv-store-sqlite",
                          "--target", "wasm32-unknown-unknown", "--lib", "--tests"))
        steps.append(step("store-wasm-clippy", "cargo", "clippy", "--locked", "-p", "iptv-store-sqlite",
                          "--target", "wasm32-unknown-unknown", "--lib", "--tests", "--", "-D", "warnings"))
        steps.append(step("store-wasm-tests", "node", "tools/wasm-test.mjs", "--cargo", "--locked",
                          "-p", "iptv-store-sqlite", "--lib", "--test", "it"))
        # The application stack's browser build: the runtime without its
        # native services, and the shell with its web host, over the store's
        # browser build. Clippy, so what only that build compiles is linted.
        steps.append(step("runtime-wasm", *WASM_CLIPPY[:3], "-p", "iptv-runtime", "--no-default-features",
                          *WASM_CLIPPY[3:]))
        steps.append(step("app-wasm", *WASM_CLIPPY[:3], "-p", "iptv-app", *WASM_CLIPPY[3:]))
        # The adapters the shell links, without the Live TV bridge.
        steps.append(step("web-adapters-wasm", *WASM_CLIPPY[:3], "-p", "iptv-web", "--no-default-features",
                          *WASM_CLIPPY[3:]))
        # The Tizen runner of the NSH interface (hosts/tizen-nsh, its own
        # workspace and lock) on the pinned toolchain; its TV module, with
        # the rebuilt std, and its size are built by hosts/tizen-nsh/build.sh.
        steps.append(step("tizen-nsh-wasm", *WASM_CLIPPY[:3], "--manifest-path", "hosts/tizen-nsh/Cargo.toml",
                          *WASM_CLIPPY[3:]))
        # The runtime's unit tests without its native services, on the host.
        steps.append(step("runtime-portable-tests", "cargo", "test", "--locked", "-p", "iptv-runtime",
                          "--no-default-features", "--lib", "--", "--format=pretty"))
    steps.extend([
        step("busy-guide-navigation", "cargo", "test", *test_args,
             "--test", "app", LATENCY, "--", "--ignored", "--exact", "--format=pretty"),
        step("busy-store-reader", "cargo", "test", *test_args,
             "--test", "app", BUSY_READER, "--", "--ignored", "--exact", "--format=pretty"),
    ])
    if host == "linux":
        # Documentation and portable wasm output are independent of the host OS.
        steps.append({**step("workspace-rustdoc", "cargo", "doc", "--locked", "--workspace", "--no-deps"),
                      "env": {"RUSTDOCFLAGS": "-D warnings"}})
        steps.append(step("workspace-doctests", "cargo", "test", *test_args, "--doc", "--", "--format=pretty"))
        steps.append(step("native-gtk-lifecycle", sys.executable, "tools/ci/run-xvfb.py",
                          "cargo", "test", *test_args, "--test", "native_player", GTK_LIFECYCLE,
                          "--", "--ignored", "--exact", "--format=pretty"))
        # Real X11 key and button events: the headless scenarios call Back directly.
        steps.append(step("native-gtk-back-input", sys.executable, "tools/ci/run-xvfb.py",
                          "cargo", "test", *test_args, "--test", "native_player", GTK_BACK_INPUT,
                          "--", "--ignored", "--exact", "--format=pretty"))
    # Test-support builds must never replace the final production configuration.
    steps.extend(app_build_steps)
    app_part = {"linux": APP_PART_STEPS, "windows": WINDOWS_APP_PART_STEPS}.get(host, MACOS_APP_PART_STEPS)
    if part == "app":
        return [check for check in steps if check["name"] in app_part]
    if part == "core":
        return [check for check in steps if check["name"] not in app_part]
    return steps


def architecture_step(package, harness, *suites):
    # Cargo exits successfully when a filter selects nothing. Require evidence
    # for each suite, even when two filters share the app executable.
    check = step(f"{package}-architecture", "cargo", "test", "--locked", "-p", package,
                 "--features", "test-support", "--test", harness, "--", "--format=pretty", "--color=never", *suites)
    check["required_suites"] = suites
    return check


def format_plan(root=ROOT):
    # --all would also format the separate NSH path dependency checkout.
    return [step("workspace-format", "cargo", "fmt", *package_args(workspace_crates(root)), "--check")]


def coverage_args(root=ROOT):
    return ["--tests", "--features", COVERAGE_FEATURES, *package_args(workspace_crates(root))]


FAILED_TEST_LINE = re.compile(r"^test (.+?) \.\.\. FAILED$")
STDOUT_HEADER = re.compile(r"^---- (.+?) stdout ----$")
PANIC_LINE = re.compile(r"^thread '([^']+)'(?: \(\d+\))? panicked at (.+)$")
RUNNING_TESTS_LINE = re.compile(r"^running \d+ tests?$")
TEST_RESULT_LINE = re.compile(r"^test result: ")


def is_test_step(argv):
    return (
        any(argv[index:index + 2] == ["cargo", "test"] for index in range(len(argv) - 1))
        or "tools/wasm-test.mjs" in argv
    )


class FailureCollector:
    """Extract failing test names and first panic lines from streamed libtest output."""

    def __init__(self):
        self._order = []
        self._panics = {}
        self._inner_panics = set()
        self._top_level_failed = set()
        self._current_test = None
        self._embedded_child = 0
        self._pending_panic_location = None
        self._in_failures_list = False

    def _record_test(self, name):
        if name not in self._panics:
            self._order.append(name)
            self._panics[name] = None

    def _set_panic(self, name, panic, inner=False):
        self._record_test(name)
        if inner:
            if name not in self._inner_panics:
                self._panics[name] = panic
                self._inner_panics.add(name)
        elif self._panics[name] is None:
            self._panics[name] = panic

    def feed(self, raw_line):
        line = raw_line.rstrip("\r\n")
        if self._pending_panic_location is not None:
            test_name, location, is_inner = self._pending_panic_location
            self._pending_panic_location = None
            detail = line.strip()
            if detail:
                self._set_panic(test_name, f"{location} {detail}", inner=is_inner)
                return
            self._set_panic(test_name, location.rstrip(":"), inner=is_inner)

        if self._current_test is not None and RUNNING_TESTS_LINE.match(line):
            self._embedded_child += 1
            return

        if self._embedded_child > 0:
            if TEST_RESULT_LINE.match(line):
                self._embedded_child -= 1
                return
            if match := STDOUT_HEADER.match(line):
                header_name = match.group(1)
                if header_name in self._top_level_failed and header_name != self._current_test:
                    self._embedded_child = 0
                    self._current_test = header_name
                    self._record_test(header_name)
                    self._in_failures_list = False
                return
            if match := PANIC_LINE.match(line):
                location = match.group(2).strip()
                if location.endswith(":"):
                    self._pending_panic_location = (self._current_test, location, True)
                else:
                    self._set_panic(self._current_test, location, inner=True)
            return

        if match := FAILED_TEST_LINE.match(line):
            name = match.group(1)
            self._top_level_failed.add(name)
            self._record_test(name)
            self._in_failures_list = False
            return

        if match := STDOUT_HEADER.match(line):
            self._current_test = match.group(1)
            self._record_test(self._current_test)
            self._in_failures_list = False
            return

        if line == "failures:":
            self._current_test = None
            self._in_failures_list = True
            return

        if TEST_RESULT_LINE.match(line):
            self._current_test = None
            self._in_failures_list = False
            return

        if self._in_failures_list:
            if line.startswith("    ") and line.strip():
                self._record_test(line.strip())
                return
            if line.strip():
                self._in_failures_list = False

        if match := PANIC_LINE.match(line):
            target = self._current_test or match.group(1)
            location = match.group(2).strip()
            if location.endswith(":"):
                self._pending_panic_location = (target, location, False)
            else:
                self._set_panic(target, location, inner=False)

    def failures(self):
        if self._pending_panic_location is not None:
            test_name, location, is_inner = self._pending_panic_location
            self._pending_panic_location = None
            self._set_panic(test_name, location.rstrip(":"), inner=is_inner)
        return [{"test": name, "panic": self._panics[name]} for name in self._order]


def _single_line(text, limit=300):
    cleaned = " ".join(text.split())
    if len(cleaned) > limit:
        return cleaned[:limit - 3] + "..."
    return cleaned


def format_failure_markdown(summary, max_items=50):
    lines = [f"### Check failure: `{summary['step']}` (exit {summary['exit_code']})"]
    if summary.get("error"):
        lines.append(f"- {_single_line(summary['error'])}")
    failures = summary.get("failures", [])
    if failures:
        lines.append("")
        for item in failures[:max_items]:
            test = item["test"].replace("`", "'")
            if item.get("panic"):
                panic = _single_line(item["panic"]).replace("`", "'")
                lines.append(f"- `{test}` — `{panic}`")
            else:
                lines.append(f"- `{test}`")
        if len(failures) > max_items:
            lines.append(f"- ... and {len(failures) - max_items} more")
    return "\n".join(lines) + "\n"


def write_failure_summary(summary, failure_summary=None, step_summary=None):
    if failure_summary is not None:
        path = Path(failure_summary)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    summary_path = step_summary
    if summary_path is None:
        env_path = os.environ.get("GITHUB_STEP_SUMMARY")
        summary_path = Path(env_path) if env_path else None
    if summary_path is not None:
        path = Path(summary_path)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as handle:
            handle.write(format_failure_markdown(summary))


def _write_stream_line(line):
    """Print UTF-8 child output safely even when stdout uses a legacy encoding (e.g. Windows cp1252)."""
    try:
        print(line, end="", flush=True)
    except UnicodeEncodeError:
        encoding = getattr(sys.stdout, "encoding", None) or "ascii"
        safe = line.encode(encoding, errors="replace").decode(encoding, errors="replace")
        print(safe, end="", flush=True)


def record_harnesses(argv, options, output, root, collector=None):
    """Keep the workspace test output and record the exact Cargo executables."""
    separator = argv.index("--")
    argv = [*argv[:separator], "--message-format=json-render-diagnostics", *argv[separator:]]
    harnesses = {}
    with subprocess.Popen(argv, cwd=options["cwd"], env=options.get("env"),
                          stdout=subprocess.PIPE, text=True,
                          encoding="utf-8", errors="replace") as process:
        for line in process.stdout:
            try:
                message = json.loads(line) if line.startswith("{") else {}
            except ValueError:
                message = {}
            reason = message.get("reason")
            if reason == "compiler-artifact":
                target = message["target"]
                if (target["name"] in PERFORMANCE_HARNESSES and "test" in target["kind"]
                        and Path(message["manifest_path"]) == root / "crates/iptv-app/Cargo.toml"
                        and message.get("executable")):
                    name = target["name"]
                    executable = message["executable"]
                    if name in harnesses and harnesses[name] != executable:
                        raise ValueError(f"Cargo reported two executables for {name}")
                    harnesses[name] = executable
            elif reason not in ("build-finished", "build-script-executed", "compiler-message"):
                _write_stream_line(line)
                if collector is not None:
                    collector.feed(line)
        status = process.wait()
    if status == 0:
        if harnesses.keys() != PERFORMANCE_HARNESSES:
            raise ValueError("Cargo did not report both Patina performance harnesses")
        output.write_text(json.dumps(harnesses), encoding="utf-8")
    return status


def stream_command(argv, options, collector, required_suites=()):
    """Stream a test command live while collecting failing tests and panics."""
    missing = set(required_suites)
    with subprocess.Popen(argv, cwd=options["cwd"], env=options.get("env"),
                          stdout=subprocess.PIPE, text=True,
                          encoding="utf-8", errors="replace") as process:
        for line in process.stdout:
            _write_stream_line(line)
            collector.feed(line)
            if missing and (match := re.fullmatch(r"test (\w+::)\S+ \.\.\. ok", line.rstrip())):
                missing.discard(match.group(1))
        status = process.wait()
    if not status and missing:
        print(f"No passing tests for {', '.join(sorted(missing))}", file=sys.stderr)
        return 1
    return status


def run(steps, root=ROOT, runner=subprocess.run, harness_output=None, failure_summary=None, step_summary=None):
    for check in steps:
        print(f"==> {check['name']}", flush=True)
        # This is a display string only; execution always uses the argv array.
        print(shlex.join(check["argv"]), flush=True)
        options = {"cwd": root, "check": False}
        if check.get("env"):
            options["env"] = dict(os.environ, **check["env"])
        # A protected macOS Python may strip the shell's DYLD_* variables.
        # Restore the selected runtime for Cargo without changing our environment.
        if sys.platform == "darwin" and (directory := os.environ.get("IPTV_RS_MPV_LIB_DIR")):
            options["env"] = dict(options.get("env", os.environ), DYLD_LIBRARY_PATH=directory)
        collector = FailureCollector()
        try:
            if harness_output and check["name"] in HARNESS_STEPS:
                status = record_harnesses(check["argv"], options, harness_output, root, collector=collector)
            elif runner is subprocess.run and is_test_step(check["argv"]):
                status = stream_command(check["argv"], options, collector, check.get("required_suites", ()))
            else:
                status = runner(check["argv"], **options).returncode
        except (OSError, ValueError) as error:
            print(f"could not start {check['name']}: {error}", file=sys.stderr)
            write_failure_summary(
                {"schema_version": 1, "status": "failed", "step": check["name"],
                 "exit_code": 127, "error": str(error), "failures": []},
                failure_summary=failure_summary,
                step_summary=step_summary,
            )
            return 127
        if status:
            print(f"{check['name']} failed (exit {status})", file=sys.stderr)
            write_failure_summary(
                {"schema_version": 1, "status": "failed", "step": check["name"],
                 "exit_code": status, "failures": collector.failures()},
                failure_summary=failure_summary,
                step_summary=step_summary,
            )
            return status
    return 0


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    listing = actions.add_parser("list", help="show the common Rust plan without executing it")
    listing.add_argument("--json", action="store_true")
    listing.add_argument("--release", action="store_true", help="build the normal app in release mode")
    running = actions.add_parser("run", help="stream the common Rust checks, failing fast")
    running.add_argument("--release", action="store_true", help="build the normal app in release mode")
    running.add_argument("--harness-output", type=Path, default=os.environ.get("IPTV_CI_HARNESSES") or None,
                         help="record workspace test executables for performance journeys")
    running.add_argument("--failure-summary", type=Path,
                         default=os.environ.get("IPTV_CI_FAILURE_SUMMARY") or None,
                         help="write a JSON failure summary when a check fails")
    for action in (listing, running):
        action.add_argument("--skip-app-build", action="store_true", help="reuse the app build already verified by packaging")
        action.add_argument("--test-threads", type=int, default=os.environ.get("IPTV_CI_TEST_THREADS") or None,
                            help="override the Rust test threads for the workspace test step")
        action.add_argument("--tier", choices=("pr", "full", "native"), default="full")
        action.add_argument("--host", choices=("linux", "macos", "windows"), default="linux")
        action.add_argument("--part", choices=PARTS,
                            help="run one of the two parallel CI parts instead of the whole plan")
        action.add_argument("--app-tests", action="store_true",
                            help="also run the application harnesses in the macOS native tier")
    actions.add_parser("wayland-cadence", help="measure native video on a visible 60 Hz Wayland display")
    actions.add_parser("format", help="check formatting of workspace packages only")
    actions.add_parser("architecture", help="check runtime shell boundaries, app architecture and catalog")
    inventory = actions.add_parser("inventory", help="print the shared crate inventory")
    inventory.add_argument("--kind", choices=("workspace", "libraries", "portable"), default="workspace")
    inventory.add_argument("--cargo-args", action="store_true")
    actions.add_parser("coverage-args", help="print default coverage package/feature arguments")
    options = parser.parse_args(argv)
    if getattr(options, "test_threads", None) is not None and options.test_threads < 1:
        parser.error("--test-threads must be positive")
    if options.action in ("list", "run"):
        if options.part and options.tier == "native" and options.host != "windows":
            parser.error("plan parts split the pr, full and Windows native tiers only")
        if options.app_tests and (options.tier != "native" or options.host != "macos"):
            parser.error("--app-tests selects the macOS native tier's application harnesses")
    if options.action == "inventory":
        crates = PORTABLE if options.kind == "portable" else workspace_crates()
        if options.kind == "libraries":
            crates = tuple(crate for crate in crates if crate != "iptv-app")
        print(" ".join(package_args(crates)) if options.cargo_args else "\n".join(crates))
    elif options.action == "coverage-args":
        print(" ".join(coverage_args()))
    elif options.action == "wayland-cadence":
        if sys.platform != "linux":
            parser.error("wayland-cadence requires a visible Linux Wayland display")
        return run([step("wayland-cadence", "cargo", "test", "--locked", "-p", "iptv-app",
                         "--features", "test-support", "--test", "native_player", WAYLAND_CADENCE,
                         "--", "--ignored", "--exact", "--nocapture")])
    elif options.action == "architecture":
        # The runtime scans app sources, including code gated by test-support.
        return run([
            architecture_step("iptv-runtime", "it", "shell_boundary::"),
            architecture_step("iptv-app", "app", "architecture::", "catalog_lint::"),
        ])
    elif options.action == "format":
        failure_summary = Path(path) if (path := os.environ.get("IPTV_CI_FAILURE_SUMMARY")) else None
        return run(format_plan(), failure_summary=failure_summary)
    elif options.action == "run":
        if options.harness_output and (options.tier == "native" or options.part == "core"):
            parser.error("this plan does not build the performance harnesses")
        return run(plan(release=options.release, tier=options.tier, host=options.host, test_threads=options.test_threads,
                        skip_app_build=options.skip_app_build, part=options.part, app_tests=options.app_tests),
                   harness_output=options.harness_output, failure_summary=options.failure_summary)
    else:
        checks = plan(release=options.release, tier=options.tier, host=options.host, test_threads=options.test_threads,
                      skip_app_build=options.skip_app_build, part=options.part, app_tests=options.app_tests)
        if options.json:
            print(json.dumps(checks, indent=2))
        else:
            for check in checks:
                print(f"{check['name']}: {shlex.join(check['argv'])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
