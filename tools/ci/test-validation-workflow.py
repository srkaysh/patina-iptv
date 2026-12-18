#!/usr/bin/env python3
"""The tier workflows keep required checks, exact-SHA releases and native coverage."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]


def module(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "tools/ci" / (name + ".py"))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


class Workflows(unittest.TestCase):
    def test_only_the_orchestrator_subscribes_validation_lanes_to_pr_push_and_schedule(self):
        for name in ("ci", "windows", "android", "coverage", "package-check", "windows-package-check",
                     "android-smoke", "import-stress", "fuzz", "ios", "credentials"):
            text = (ROOT / f".github/workflows/{name}.yml").read_text()
            triggers = text.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
            self.assertIn("  workflow_call:", triggers, name)
            for event in ("pull_request", "push", "schedule", "merge_group"):
                self.assertNotRegex(triggers, rf"(?m)^  {event}:", name)
        text = (ROOT / ".github/workflows/validation.yml").read_text()
        for event in ("pull_request", "push", "schedule", "merge_group"):
            self.assertRegex(text, rf"(?m)^  {event}:")
        self.assertIn("branches: [master]", text)

    def test_the_waiver_marker_step_matches_the_planner_and_follows_the_gate(self):
        text = (ROOT / ".github/workflows/validation.yml").read_text()
        spec = importlib.util.spec_from_file_location("validation_plan", ROOT / "tools/ci/validation-plan.py")
        plan = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(plan)
        step = f"      - name: {plan.WAIVER_STEP}\n        if: steps.gate.outputs.macos_waived == 'true'\n"
        self.assertIn(step, text)
        self.assertLess(text.index("run: python3 tools/ci/validation-plan.py gate"), text.index(step))

    def test_every_ci_helper_test_is_in_the_local_check_wrapper(self):
        wrapper = (ROOT / "tools/check.sh").read_text()
        for path in (ROOT / "tools/ci").glob("test-*.py"):
            self.assertIn(path.relative_to(ROOT).as_posix(), wrapper)

    def test_helpers_lint_workflows_with_a_checksum_pinned_actionlint(self):
        text = (ROOT / ".github/workflows/validation.yml").read_text()
        self.assertIn("actionlint: ${{ steps.select.outputs.actionlint }}", text)
        helpers = text.split("  helpers:\n", 1)[1].split("  host:\n", 1)[0]
        lint = helpers.split("      - name: Lint workflow definitions\n", 1)[1].split("      - name:", 1)[0]
        self.assertIn("if: needs.plan.outputs.actionlint == 'true'", lint)
        self.assertIn("timeout-minutes: 3", lint)
        self.assertIn("v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz", lint)
        self.assertIn("8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8", lint)
        self.assertLess(lint.index("sha256sum --check"), lint.index("tar -xzf"))
        self.assertIn('"$RUNNER_TEMP/actionlint/actionlint" -shellcheck= -pyflakes=', lint)
        # Workflow lint precedes the expensive compiler/NSH helper setup.
        self.assertLess(helpers.index("Lint workflow definitions"), helpers.index("Read the compiler and NSH pins"))

    def test_every_pull_request_runs_the_changelog_guard_from_the_base_branch(self):
        text = (ROOT / ".github/workflows/validation.yml").read_text()
        helpers = text.split("  helpers:\n", 1)[1].split("  host:\n", 1)[0]
        self.assertNotIn("\n    if:", helpers.split("    steps:", 1)[0])
        guard = helpers.split("      - name: Keep CHANGELOG.md to release-prep pull requests\n", 1)[1]
        guard = guard.split("      - name:", 1)[0]
        self.assertIn("        if: github.event_name == 'pull_request'\n", guard)
        # The checker is the base commit's, never the pull request's own.
        self.assertIn('git show "HEAD^1:tools/ci/$script" > "$trusted/$script"', guard)
        self.assertIn("for script in changelog-sources.py changelog_sections.py; do", guard)
        self.assertIn('python3 "$trusted/changelog-sources.py" --root "$PWD" guard', guard)
        self.assertNotIn("python3 tools/ci/changelog-sources.py", guard)
        self.assertIn("SAME_REPOSITORY: ${{ github.event.pull_request.head.repo.full_name == github.repository }}",
                      guard)
        # Before the base has the checker, the step says so and passes.
        self.assertLess(guard.index("git cat-file -e"), guard.index("git show"))
        self.assertIn("::notice::", guard)
        # The merge commit and its first parent are present.
        checkout = helpers.split("    steps:", 1)[1].split("      - name:", 1)[0]
        self.assertIn("fetch-depth: 0", checkout)

    def test_windows_installer_repetition_defaults_cover_both_entrypoints(self):
        text = (ROOT / ".github/workflows/windows-package-check.yml").read_text()
        triggers = text.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        # A reusable workflow keeps its caller's event name. Manual Validation
        # must receive the same safe default as a direct package dispatch.
        for event in ("workflow_call", "workflow_dispatch"):
            block = triggers.split(f"  {event}:\n", 1)[1].split("\n  workflow_", 1)[0]
            self.assertIn("      repetitions:", block)
            self.assertIn("        type: number", block)
            self.assertIn("        default: 1", block)
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        call = validation.split("uses: ./.github/workflows/windows-package-check.yml", 1)[1].split("\n  ", 1)[0]
        self.assertNotIn("repetitions:", call)
        run = text.split("      - name: Build and exercise the installer\n", 1)[1].split("      - name:", 1)[0]
        self.assertIn("SMOKE_REPETITIONS: ${{ inputs.repetitions }}", run)
        self.assertIn("$env:SMOKE_REPETITIONS -notmatch '^[1-5]$'", run)
        self.assertNotIn("GITHUB_EVENT_NAME", run)
        self.assertNotIn("github.event_name", run)
        self.assertNotIn("|| 1", run)
        self.assertLess(run.index("-notmatch"), run.index("./tools/package-windows.ps1"))
        self.assertIn("./tools/ci/check-windows-package.ps1", run)

    def test_standalone_lanes_do_not_emit_legacy_required_names(self):
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        android = (ROOT / ".github/workflows/android.yml").read_text()
        self.assertIn("name: host-tests (${{ matrix.os }}${{ matrix.part && format(', {0}', matrix.part) || '' }}"
                      "${{ matrix.macos-part && format(', {0}', matrix.macos-part) || '' }})", host)
        self.assertIn("name: android-packaging", android)

    def test_standalone_lanes_pass_prerequisite_options_to_setup(self):
        for name, option in (("credentials", "policy-tool: 'false'"), ("import-stress", "prerequisites: store")):
            with self.subTest(name=name):
                text = (ROOT / f".github/workflows/{name}.yml").read_text()
                checkout, setup = text.split("      - uses: ./.github/actions/setup\n", 1)
                self.assertNotIn(option, checkout)
                self.assertIn(option, setup.split("      - name:", 1)[0])

    def test_native_validation_has_no_signing_environment(self):
        for name in ("ios", "credentials"):
            text = (ROOT / f".github/workflows/{name}.yml").read_text()
            self.assertNotIn("secrets.", text)
            self.assertNotIn("environment:", text)
            self.assertIn("timeout-minutes:", text)

    def test_non_pr_windows_runs_have_independent_concurrency_groups(self):
        text = (ROOT / ".github/workflows/windows.yml").read_text()
        self.assertIn("format('windows-run-{0}', github.run_id)", text)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", text)

    def test_windows_evidence_and_attempt_scoped_timings_and_failure_summaries(self):
        windows = (ROOT / ".github/workflows/windows.yml").read_text()
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        packages = (ROOT / ".github/workflows/package-check.yml").read_text()
        # Windows logs a cold PowerShell start and runner load before running tests.
        self.assertLess(windows.index("powershell.exe -NoProfile -Command exit"),
                        windows.index("./tools/build-windows.ps1 -Check"))
        self.assertIn("Win32_OperatingSystem", windows)
        self.assertIn("Win32_Processor", windows)
        # Windows collects and uploads attempt-scoped app scenario timings.
        self.assertIn("IPTV_RS_TEST_TIMINGS: ${{ runner.temp }}\\patina-app-timings", windows)
        self.assertIn("New-Item -ItemType Directory -Force -Path $env:IPTV_RS_TEST_TIMINGS", windows)
        self.assertIn("name: app-scenario-timings-windows-${{ github.run_attempt }}", windows)
        # Existing timing uploads are also attempt-scoped.
        self.assertIn("name: app-scenario-timings-${{ runner.os == 'macOS' && 'macos' || 'linux' }}-${{ github.run_attempt }}", ci)
        self.assertIn("name: app-scenario-timings-macos-${{ github.run_attempt }}", packages)
        # Every host/Windows/package check-plan runner wires IPTV_CI_FAILURE_SUMMARY and uploads an attempt-scoped artifact.
        self.assertIn("IPTV_CI_FAILURE_SUMMARY: ${{ runner.temp }}\\patina-failure-summary.json", windows)
        suffix = "${{ matrix.part != 'all' && format('-{0}', matrix.part) || '' }}"
        self.assertIn(f"name: failure-summary-windows{suffix}-${{{{ github.run_attempt }}}}", windows)
        self.assertIn(f"name: rust-timings-windows{suffix}", windows)
        self.assertIn("IPTV_CI_FAILURE_SUMMARY: ${{ runner.temp }}/patina-failure-summary.json", ci)
        self.assertIn(
            "name: failure-summary-${{ matrix.os }}${{ matrix.part && format('-{0}', matrix.part) || '' }}"
            "${{ matrix.macos-part && format('-{0}', matrix.macos-part) || '' }}-${{ github.run_attempt }}",
            ci,
        )
        self.assertIn("IPTV_CI_FAILURE_SUMMARY: ${{ runner.temp }}/patina-failure-summary.json", packages)
        self.assertIn("name: failure-summary-macos-package-${{ github.run_attempt }}", packages)

    def test_windows_pull_requests_split_native_checks(self):
        windows = (ROOT / ".github/workflows/windows.yml").read_text()
        # The full tier (master merges, releases) splits the same way.
        self.assertIn("""part: ${{ fromJSON('["core","app"]') }}""", windows)
        self.assertIn("WINDOWS_CHECK_PART: ${{ matrix.part }}", windows)
        self.assertIn("-Part $env:WINDOWS_CHECK_PART", windows)
        self.assertIn("Verify Windows executable icon and generated runner lock\n        if: matrix.part != 'core'", windows)

    def test_diagnostic_and_timing_artifacts_are_attempt_scoped(self):
        def parse_yaml_scalar(raw: str) -> str:
            text = raw.strip()
            if text.startswith("'"):
                end = text.find("'", 1)
                return text[1:end] if end != -1 else text[1:]
            if text.startswith('"'):
                end = text.find('"', 1)
                return text[1:end] if end != -1 else text[1:]
            return re.sub(r"\s+#.*$", "", text).strip()

        prefixes = ("app-scenario-timings-", "failure-summary-", "boundary-delay-sweep-")
        found = 0
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = workflow.read_text(encoding="utf-8")
            for step in re.split(r"(?m)^      - ", text)[1:]:
                if not re.search(r"(?m)^(?:        )?uses:\s*actions/upload-artifact@\S+", step):
                    continue
                with_match = re.search(r"(?m)^        with:\n((?:          .*\n?)+)", step)
                if not with_match:
                    continue
                name_match = re.search(r"(?m)^          name:\s*(.+)$", with_match.group(1))
                if not name_match:
                    continue
                artifact_name = parse_yaml_scalar(name_match.group(1))
                if artifact_name.startswith(prefixes):
                    found += 1
                    self.assertTrue(
                        artifact_name.endswith("-${{ github.run_attempt }}"),
                        f"{workflow.name}: diagnostic artifact {artifact_name!r} must be attempt-scoped",
                    )
        self.assertGreaterEqual(found, 7)

    def test_validation_callers_grant_required_validation_permissions(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text(encoding="utf-8")
        # Collect every permission validation.yml requests (top-level or job-level).
        required: dict[str, str] = {}
        for perm, level in re.findall(r"(?m)^\s+([a-z-]+):\s+(read|write)\s*$", validation):
            if required.get(perm) != "write":
                required[perm] = level
        self.assertTrue({"contents", "actions", "checks"}.issubset(required))

        def parse_permissions(block: str) -> dict[str, str]:
            return dict(re.findall(r"(?m)^\s+([a-z-]+):\s+(read|write|none)\s*$", block))

        callers = 0
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            if workflow.name == "validation.yml":
                continue
            text = workflow.read_text(encoding="utf-8")
            if "uses: ./.github/workflows/validation.yml" not in text:
                continue
            callers += 1
            top_match = re.search(r"(?m)^permissions:\n((?:  [^\n]+\n)*)", text)
            top_perms = parse_permissions(top_match.group(1)) if top_match else {}
            # Check each job calling validation.yml; a job-level permissions block
            # overrides the top-level permissions for that job.
            jobs_section = text.split("\njobs:\n", 1)[1] if "\njobs:\n" in text else ""
            for job_block in re.split(r"(?m)^  (?=[A-Za-z0-9_-]+:\s*$)", jobs_section):
                if "uses: ./.github/workflows/validation.yml" not in job_block:
                    continue
                job_match = re.search(r"(?m)^    permissions:\n((?:      [^\n]+\n)*)", job_block)
                effective = parse_permissions(job_match.group(1)) if job_match else top_perms
                for perm, needed in sorted(required.items()):
                    granted = effective.get(perm)
                    ok = granted == "write" or (needed == "read" and granted == "read")
                    self.assertTrue(
                        ok,
                        f"{workflow.name} calls validation.yml and must grant `{perm}: {needed}` "
                        f"(got {granted!r})",
                    )
        self.assertGreaterEqual(callers, 1)

    def test_aggregate_waits_for_every_lane_and_current_protection_mirrors_it(self):
        plan = module("validation-plan")
        text = (ROOT / ".github/workflows/validation.yml").read_text()
        aggregate = text.split("  validation:\n", 1)[1].split("  protected-contexts:", 1)[0]
        needs = re.search(r"needs: \[(.*?)\]", aggregate)[1].split(", ")
        self.assertEqual(set(needs), {"plan", "helpers", "candidate", "tools", *plan.LANES})
        self.assertIn("if: always()", aggregate)
        aliases = text.split("  protected-contexts:\n", 1)[1]
        self.assertIn("needs: validation", aliases)
        self.assertIn("always() && vars.PATINA_REQUIRE_AGGREGATE_ONLY != 'true'", aliases)
        self.assertIn("github.event_name == 'pull_request'", aliases)
        self.assertIn("github.event_name == 'merge_group'", aliases)
        for context in ("test (ubuntu-24.04)", "test (macos-15)", "android"):
            self.assertIn(context, aliases)
        self.assertIn('test "$RESULT" = success', aliases)

    def test_collocated_credentials_report_success_from_linux_only(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn("credentials: ${{ needs.plan.outputs.credentials_on_host == 'true' }}", validation)
        self.assertIn("needs.plan.outputs.credentials_on_host != 'true'", validation)
        step = host.split("        id: credentials\n", 1)[1].split("      - name:", 1)[0]
        self.assertIn("if: matrix.part == 'core' && inputs.credentials", step)
        self.assertLess(step.index("tools/ci/isolated-credentials.py"), step.index("verified=true"))
        self.assertIn("credentials-verified: ${{ steps.credentials.outputs.verified }}", host)

    def test_collocated_ios_reports_success_from_macos_only(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        packages = (ROOT / ".github/workflows/package-check.yml").read_text()
        # A split macOS full tier compiles iOS once, in its core part (#336).
        for job, workflow, platforms in (("host", host, "matrix.os == 'macos-15' && matrix.macos-part != 'app'"),
                                         ("packages", packages, "matrix.platform == 'macos'")):
            self.assertIn(f"ios: ${{{{ needs.plan.outputs.ios_on_host == 'true' && needs.plan.outputs.macos_host == '{job}' }}}}", validation)
            step = workflow.split("        id: ios\n", 1)[1].split("      - ", 1)[0]
            self.assertIn(f"if: {platforms} && inputs.ios", step)
            self.assertLess(step.index("bash tools/ci/check-ios.sh"), step.index("verified=true"))
            self.assertIn("ios-verified: ${{ steps.ios.outputs.verified }}", workflow)
        self.assertIn("needs.plan.outputs.ios_on_host != 'true'", validation)

    def test_mac_packaging_replaces_the_separate_host_and_debug_app_build(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        packages = (ROOT / ".github/workflows/package-check.yml").read_text()
        self.assertIn("skip-macos: ${{ needs.plan.outputs.macos_host != 'host' }}", validation)
        self.assertIn("inputs.skip-macos && '{\"include\":[{\"os\":\"ubuntu-24.04\",\"part\":\"core\"},{\"os\":\"ubuntu-24.04\",\"part\":\"app\"}]}'", host)
        self.assertIn("{\"os\":\"macos-15\",\"part\":\"\"}", host)
        self.assertIn("policy-tool: ${{ matrix.part == 'core' }}", host)
        self.assertIn("macos-host-tier: ${{ needs.plan.outputs.macos_host == 'packages' &&", validation)
        step = packages.split("        id: macos-host\n", 1)[1].split("      - ", 1)[0]
        self.assertIn("if: matrix.platform == 'macos' && inputs.macos-host-tier != ''", step)
        self.assertLess(packages.index("bash tools/ci/smoke-macos-dmg.sh"), packages.index("        id: macos-host"))
        self.assertLess(step.index("--skip-app-build"), step.index("verified=true"))

    def test_selected_macos_app_harness_reports_from_the_runner_that_ran_it(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        packages = (ROOT / ".github/workflows/package-check.yml").read_text()
        self.assertIn("macos_app: ${{ steps.select.outputs.macos_app }}", validation)
        for job, workflow, step_id, output in (("host", host, "host-tier", "macos-app-verified"),
                                              ("packages", packages, "macos-host", "app-verified")):
            with self.subTest(job=job):
                self.assertIn("macos-app-tests: ${{ needs.plan.outputs.macos_app == 'true' && "
                              f"needs.plan.outputs.macos_host == '{job}' }}}}", validation)
                self.assertIn(f"macos-app-verified: ${{{{ steps.{step_id}.outputs.{output} }}}}", workflow)
                self.assertIn(f"value: ${{{{ jobs.{'test' if job == 'host' else 'desktop-packages'}.outputs.macos-app-verified }}}}",
                              workflow)
                step = workflow.split(f"        id: {step_id}\n", 1)[1].split("      - ", 1)[0]
                # Only the native (PR) tier accepts the flag; full tiers run the harnesses already.
                self.assertRegex(step, r"MACOS_APP_TESTS: \$\{\{ inputs\.(tier == 'pr'|macos-host-tier == 'native') "
                                       r"&& inputs\.macos-app-tests \}\}")
                self.assertLess(step.index("app_tests=(--app-tests)"), step.index('"${app_tests[@]}"'))
                self.assertLess(step.index('"${app_tests[@]}"'), step.index(f"{output}=true"))

    def test_release_explicitly_requests_candidate_tier_and_publishes_after_artifact_checks(self):
        text = (ROOT / ".github/workflows/release.yml").read_text()
        tests = text.split("  tests:\n", 1)[1].split("  windows-sign:\n", 1)[0]
        self.assertIn("uses: ./.github/workflows/validation.yml", tests)
        self.assertIn("tier: release", tests)
        publish = text.split("  publish:\n", 1)[1].split("    runs-on:", 1)[0]
        self.assertIn("verify-windows", publish)
        self.assertIn("tests", publish)
        self.assertIn("verify-public-release.py", text)
        verify = text.split("  verify-windows:\n", 1)[1].split("  package:\n", 1)[0]
        self.assertNotIn("environment:", verify)
        self.assertNotIn("setup-windows", verify)
        self.assertIn("name: packages-windows", verify)

    def test_event_tier_expression_never_serializes_false_as_a_tier(self):
        expressions = module('test-release-workflow')
        workflow = (ROOT / '.github/workflows/validation.yml').read_text()
        expression = re.search(r'TIER: \$\{\{(.*?)\}\}', workflow)[1]
        candidate_expression = re.search(r'CANDIDATE_BUILD: \$\{\{(.*?)\}\}', workflow)[1]
        for event, ref, tier, expected in (
                ('pull_request', 'refs/pull/17/merge', '', 'pr'),
                ('merge_group', 'refs/heads/gh-readonly-queue/master/synthetic', '', 'pr'),
                ('push', 'refs/heads/master', '', 'release'),
                ('push', 'refs/tags/v9.8.7', 'release', 'release'),
                ('schedule', 'refs/heads/master', '', 'full'),
                ('workflow_dispatch', 'refs/heads/synthetic', 'candidate', 'release'),
                ('workflow_dispatch', 'refs/heads/master', 'full', 'full'),
                ('workflow_dispatch', 'refs/heads/master', 'release', 'release')):
            context = {'github': {'event_name': event, 'ref': ref}, 'inputs': {'tier': tier}}
            with self.subTest(event=event, tier=tier):
                self.assertEqual(expressions.evaluate(expression, context), expected)
                self.assertEqual(expressions.evaluate(candidate_expression, context),
                                 (event == 'push' and ref == 'refs/heads/master' and tier != 'release')
                                 or (event == 'workflow_dispatch' and tier == 'candidate'))

    def test_pr_result_reuse_is_a_master_push_opt_in_that_keeps_macos_and_the_seal(self):
        expressions = module('test-release-workflow')
        workflow = (ROOT / '.github/workflows/validation.yml').read_text()
        host = (ROOT / '.github/workflows/ci.yml').read_text()
        switch = re.search(r'REUSE_PR_RESULTS: \$\{\{(.*?)\}\}', workflow)[1]
        token = re.search(r'          GH_TOKEN: \$\{\{(.*?)\}\}\n        run: python3 tools/ci/validation-plan.py plan',
                          workflow)[1]
        for event, ref, tier, variable, expected in (
                ('push', 'refs/heads/master', '', 'true', 'true'),
                ('push', 'refs/heads/master', '', None, ''),
                ('push', 'refs/heads/master', '', 'false', 'false'),
                ('push', 'refs/heads/master', 'release', 'true', ''),
                ('push', 'refs/tags/v9.8.7', '', 'true', ''),
                ('pull_request', 'refs/pull/17/merge', '', 'true', ''),
                ('schedule', 'refs/heads/master', '', 'true', ''),
                ('workflow_dispatch', 'refs/heads/master', 'candidate', 'true', '')):
            context = {'github': {'event_name': event, 'ref': ref, 'token': 'synthetic-token'},
                       'inputs': {'tier': tier}, 'vars': {'VALIDATION_REUSE_PR_RESULTS': variable}}
            with self.subTest(event=event, ref=ref, tier=tier, variable=variable):
                self.assertEqual(expressions.evaluate(switch, context) or '', expected)
                # Pull requests also read runs for incremental planning, which is on
                # unless VALIDATION_INCREMENTAL_PR_PLAN is 'false' (tested separately).
                self.assertEqual(bool(expressions.evaluate(token, context)), event in ('push', 'pull_request'))
        plan = module('validation-plan')
        self.assertIn('reused_lanes: ${{ steps.select.outputs.reused_lanes }}', workflow)
        self.assertIn("skip-linux: ${{ contains(fromJSON(needs.plan.outputs.reused_lanes || '[]'), 'host-linux') }}",
                      workflow)
        self.assertIn('host-linux', plan.REUSABLE)
        self.assertIn("split-macos: ${{ needs.plan.outputs.tier == 'release' && needs.plan.outputs.macos_host == 'host' }}",
                      workflow)
        # Linux-only steps key on matrix.part, which a macOS part never sets.
        for entry in re.findall(r'\{"os":"macos-15"[^}]*\}', host):
            self.assertIn('"part":""', entry)
        for step in ("Native macOS updater contracts", "Verify bootstrap prerequisites match the host runner"):
            self.assertIn("matrix.macos-part != 'app'", host.split(f"- name: {step}\n", 1)[1].split("\n", 1)[0])
        self.assertIn("cargo-cache-save: ${{ matrix.macos-part != 'app' }}", host)
        self.assertIn("cache-key: ${{ matrix.part == 'app' && 'host-v2-app' || 'host-v2' }}", host)
        self.assertIn('if [ -n "$MACOS_PART" ]; then app_tests+=(--part "$MACOS_PART"); fi', host)
        matrix = re.search(r'matrix: \$\{\{ fromJSON\((.*)\) \}\}', host)[1]
        for skip_linux, skip_macos, split, expected in (
                (False, False, False, ['ubuntu-24.04 core', 'ubuntu-24.04 app', 'macos-15']),
                (True, False, False, ['macos-15']),
                (False, True, False, ['ubuntu-24.04 core', 'ubuntu-24.04 app']),
                # A master candidate runs the macOS full tier as two parallel parts (#336).
                (False, False, True, ['ubuntu-24.04 core', 'ubuntu-24.04 app', 'macos-15 core', 'macos-15 app']),
                (True, False, True, ['macos-15 core', 'macos-15 app']),
                (False, True, True, ['ubuntu-24.04 core', 'ubuntu-24.04 app'])):
            with self.subTest(skip_linux=skip_linux, skip_macos=skip_macos, split=split):
                value = expressions.evaluate(matrix, {'inputs': {'skip-linux': skip_linux, 'skip-macos': skip_macos,
                                                                 'split-macos': split}})
                legs = [' '.join(filter(None, (entry['os'], entry['part'] or entry.get('macos-part'))))
                        for entry in json.loads(value)['include']]
                self.assertEqual(legs, expected)
        # The seal re-qualifies a reused run; packaging and sealing never depend on reuse.
        seal = workflow.split('  seal-candidate:\n', 1)[1]
        self.assertIn('GH_TOKEN: ${{ github.token }}', seal.split('release-candidate.py seal', 1)[0])
        candidate = workflow.split('  candidate:\n', 1)[1].split('\n  seal-candidate:', 1)[0]
        self.assertNotIn('reuse', candidate)
        self.assertIn("needs.plan.outputs.candidate_build == 'true'", candidate)

    def test_scoped_master_pushes_are_on_for_master_pushes_unless_switched_off(self):
        expressions = module('test-release-workflow')
        workflow = (ROOT / '.github/workflows/validation.yml').read_text()
        step = workflow.split('      - name: Select validation for this commit\n', 1)[1].split('      - name:', 1)[0]
        switch = re.search(r'SCOPED_MASTER: \$\{\{(.*?)\}\}', step)[1]
        token = re.search(r'GH_TOKEN: \$\{\{(.*?)\}\}', step)[1]
        for event, ref, tier, variable, expected in (
                ('push', 'refs/heads/master', '', None, 'true'),
                ('push', 'refs/heads/master', '', 'true', 'true'),
                ('push', 'refs/heads/master', '', 'false', ''),
                # Release callers and tags keep the full candidate path.
                ('push', 'refs/heads/master', 'release', None, ''),
                ('push', 'refs/tags/v9.8.7', '', None, ''),
                ('pull_request', 'refs/pull/17/merge', '', None, ''),
                ('schedule', 'refs/heads/master', '', None, ''),
                ('workflow_dispatch', 'refs/heads/master', 'candidate', None, '')):
            context = {'github': {'event_name': event, 'ref': ref, 'token': 'synthetic-token'},
                       'inputs': {'tier': tier}, 'vars': {'VALIDATION_SCOPED_MASTER': variable}}
            with self.subTest(event=event, ref=ref, tier=tier, variable=variable):
                self.assertEqual(expressions.evaluate(switch, context) or '', expected)
                if expected:
                    # It reads master's earlier runs and the pull request runs of its tree.
                    self.assertTrue(expressions.evaluate(token, context))
        # The plan job fetches tags with full history: a missing tag builds the candidate.
        self.assertIn('fetch-depth: 0', workflow.split('  plan:\n', 1)[1].split('      - name:', 1)[0])

    def test_incremental_pr_planning_is_on_for_pull_requests_unless_switched_off(self):
        expressions = module('test-release-workflow')
        workflow = (ROOT / '.github/workflows/validation.yml').read_text()
        step = workflow.split('      - name: Select validation for this commit\n', 1)[1].split('      - name:', 1)[0]
        switch = re.search(r'INCREMENTAL_PR_PLAN: \$\{\{(.*?)\}\}', step)[1]
        token = re.search(r'GH_TOKEN: \$\{\{(.*?)\}\}', step)[1]
        draft_switch = re.search(r'DRAFT_READY_REUSE: \$\{\{(.*?)\}\}', step)[1]
        for event, variable, expected_switch, expected_token in (
                ('pull_request', 'true', 'true', True),
                ('pull_request', None, 'true', True),
                ('pull_request', '', 'true', True),
                ('pull_request', 'off', 'true', True),
                ('pull_request', 'false', '', False),
                ('push', 'true', '', True),
                ('merge_group', 'true', '', False),
                ('schedule', 'true', '', False)):
            # Each switch is independent; the plan step reads runs while either is on.
            for name, expression, other in (('VALIDATION_INCREMENTAL_PR_PLAN', switch, 'VALIDATION_DRAFT_READY_REUSE'),
                                            ('VALIDATION_DRAFT_READY_REUSE', draft_switch, 'VALIDATION_INCREMENTAL_PR_PLAN')):
                for other_value in ('false', None):
                    context = {'github': {'event_name': event, 'ref': 'refs/heads/master', 'token': 'synthetic-token'},
                               'inputs': {'tier': ''}, 'vars': {name: variable, other: other_value}}
                    with self.subTest(event=event, switch=name, variable=variable, other=other_value):
                        self.assertEqual(expressions.evaluate(expression, context) or '', expected_switch)
                        self.assertEqual(bool(expressions.evaluate(token, context)),
                                         expected_token or (event == 'pull_request' and other_value is None))
        for name, expression in (('PR_ACTION', 'github.event.action'), ('PR_NUMBER', 'github.event.pull_request.number'),
                                 ('HEAD_REF', 'github.head_ref'),
                                 ('HEAD_REPOSITORY', 'github.event.pull_request.head.repo.full_name')):
            self.assertIn(f'{name}: ${{{{ {expression} }}}}', step)
        # The ancestry and per-path comparison need the PR's history in the checkout.
        self.assertIn('fetch-depth: 0', workflow.split('  plan:\n', 1)[1].split('      - name:', 1)[0])
        self.assertIn('incremental: ${{ steps.select.outputs.incremental }}', workflow)

    def test_delegated_helpers_retain_the_real_runner_lock_check(self):
        text = (ROOT / '.github/workflows/validation.yml').read_text()
        helpers = text.split('  helpers:\n', 1)[1].split('  host:\n', 1)[0]
        self.assertIn('python3 tools/ci/check-package-lock.py', helpers)
        host = text.split('  host:\n', 1)[1].split('  ios:\n', 1)[0]
        self.assertIn('needs: plan', host)
        self.assertIn('helpers-checked: true', host)

    def test_delegated_helpers_run_every_helper_test_the_host_skips(self):
        # tools/check.sh skips its helper tests when the helpers job ran
        # them separately (IPTV_HELPERS_CHECKED): each must be in that job, by name or
        # through its tools/ci/test-*.py loop.
        script = (ROOT / 'tools/check.sh').read_text()
        guards = script.split('if [ "${IPTV_HELPERS_CHECKED:-false}" != true ]; then\n')[1:]
        skipped = '\n'.join(block.split('\nfi\n', 1)[0] for block in guards)
        tests = re.findall(r'python3 (\S+\.py)', skipped)
        self.assertIn('python3 -m unittest discover -s tools -p test_version.py', skipped)
        self.assertIn('hosts/tizen-nsh/test_sections.py', tests)
        text = (ROOT / '.github/workflows/validation.yml').read_text()
        helpers = text.split('  helpers:\n', 1)[1].split('  host:\n', 1)[0]
        self.assertIn('for script in tools/ci/test-*.py; do python3 "$script"; done', helpers)
        self.assertIn('python3 -m unittest discover -s tools -p test_version.py', helpers)
        for test in tests:
            if re.fullmatch(r'tools/ci/test-[^/]+\.py', test):
                continue
            self.assertIn(f'python3 {test}\n', helpers, test)

    def test_reusable_lanes_can_run_without_the_optional_shared_builder(self):
        for filename, jobs in {
            "package-check.yml": ("desktop-packages",),
            "android-smoke.yml": ("build", "smoke"),
            "unsigned-candidate.yml": ("windows-package", "sbom"),
        }.items():
            workflow = (ROOT / ".github/workflows" / filename).read_text()
            for job in jobs:
                guard = workflow.split(f"\n  {job}:\n", 1)[1].splitlines()[0]
                self.assertIn("if:", guard)
                self.assertIn("!cancelled()", guard)
        smoke = (ROOT / ".github/workflows/android-smoke.yml").read_text()
        self.assertIn("!cancelled() && needs.build.result == 'success'", smoke)

    def test_master_candidate_owns_shipping_builds_and_release_uses_same_recipe(self):
        text = (ROOT / '.github/workflows/validation.yml').read_text()
        self.assertIn("&& 'validation-master'", text)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", text)
        self.assertIn("inputs.tier != 'release'", text)
        candidate = text.split('  candidate:\n', 1)[1].split('  seal-candidate:', 1)[0]
        self.assertIn('needs: [plan, tools]', candidate)
        self.assertIn("needs.plan.outputs.candidate_build == 'true'", candidate)
        self.assertIn('needs: [plan, validation, candidate]', text)
        self.assertIn('uses: ./.github/workflows/unsigned-candidate.yml', candidate)
        self.assertIn('release-candidate.py seal', text)
        release = (ROOT / '.github/workflows/release.yml').read_text()
        self.assertIn('release-candidate.py select', release)
        self.assertIn('uses: ./.github/workflows/unsigned-candidate.yml', release)
        unsigned = (ROOT / '.github/workflows/unsigned-candidate.yml').read_text()
        self.assertNotIn('environment:', unsigned)
        self.assertNotIn('secrets.', unsigned)
        self.assertIn('check-linux-packages.sh', unsigned)
        self.assertIn('check-windows-package.ps1', unsigned)
        self.assertIn('prepare-android.sh', unsigned)
        self.assertNotIn('bundleDebug', (ROOT / '.github/workflows/android.yml').read_text())
        smoke = (ROOT / '.github/workflows/android-smoke.yml').read_text()
        self.assertIn('testDebugUnitTest lintDebug assembleDebug', smoke)
        self.assertIn('testReleaseUnitTest lintRelease', (ROOT / 'tools/ci/prepare-android.sh').read_text())

    @unittest.skipUnless(shutil.which("bash"), "candidate seal gate uses Bash")
    def test_failed_master_gate_leaves_a_retryable_seal_before_artifact_downloads(self):
        expressions = module("test-release-workflow")
        workflow = (ROOT / ".github/workflows/validation.yml").read_text()
        seal = workflow.split("  seal-candidate:\n", 1)[1]
        condition = re.search(r"if: \$\{\{(.*?)\}\}", seal)[1]
        for event, ref, tier, cancelled, expected in (
            ("push", "refs/heads/master", "", False, True),
            ("push", "refs/heads/master", "", True, False),
            ("push", "refs/heads/master", "release", False, False),
            ("push", "refs/tags/v9.8.7", "", False, False),
            ("workflow_dispatch", "refs/heads/master", "candidate", False, False),
            ("pull_request", "refs/pull/17/merge", "", False, False),
        ):
            with self.subTest(event=event, ref=ref, cancelled=cancelled):
                self.assertEqual(expressions.evaluate(condition, {
                    "github": {"event_name": event, "ref": ref}, "inputs": {"tier": tier},
                    "workflow_cancelled": cancelled,
                }), expected)
                # A failed plan (no output) still records a failed seal; a scoped
                # master push that built no candidate has nothing to seal.
                for candidate_build, sealed in (("true", expected), ("", expected), ("false", False)):
                    self.assertEqual(expressions.evaluate(condition, {
                        "github": {"event_name": event, "ref": ref}, "inputs": {"tier": tier},
                        "workflow_cancelled": cancelled,
                        "needs": {"plan": {"outputs": {"candidate_build": candidate_build}}},
                    }), sealed)

        before_downloads = seal.split("      - uses:", 1)[0]
        self.assertIn("VALIDATION_RESULT: ${{ needs.validation.result }}", before_downloads)
        self.assertIn("BUILD_RESULT: ${{ needs.candidate.result }}", before_downloads)
        check = textwrap.dedent(before_downloads.split("        run: |\n", 1)[1])
        environment = {"PLAN_RESULT": "success", "VALIDATION_RESULT": "success", "BUILD_RESULT": "success"}
        for job, result, expected in ((None, "", 0), ("PLAN_RESULT", "failure", 1),
                                      ("VALIDATION_RESULT", "cancelled", 1), ("BUILD_RESULT", "skipped", 1)):
            with self.subTest(job=job, result=result):
                env = os.environ | environment | ({job: result} if job else {})
                run = subprocess.run(["bash", "-euo", "pipefail", "-c", check], env=env,
                                     capture_output=True, text=True)
                self.assertEqual(run.returncode, expected, run.stderr)
                if expected:
                    self.assertIn("Re-run failed jobs", run.stdout)

    def test_android_release_compiles_both_abis_before_one_assembly(self):
        unsigned = (ROOT / '.github/workflows/unsigned-candidate.yml').read_text()
        native = unsigned.split('  android-native:\n', 1)[1].split('  android-package:\n', 1)[0]
        self.assertIn('abi: [arm64-v8a, armeabi-v7a]', native)
        self.assertIn('ABIS: ${{ matrix.abi }}', native)
        self.assertIn('tools/sync-host.sh --release', native)
        self.assertIn('name: android-native-${{ matrix.abi }}', native)
        android, desktop = unsigned.split('  android-package:\n', 1)[1].split('  package:\n', 1)
        self.assertIn('needs: android-native', android)
        self.assertIn('pattern: android-native-*', android)
        self.assertLess(android.index('merge-android-native.py'), android.index('prepare-android.sh'))
        self.assertEqual(unsigned.count('name: signing-input-android'), 1)
        self.assertIn('needs: dispatch-plan', desktop)
        self.assertIn('fromJSON(inputs.desktop-matrix || needs.dispatch-plan.outputs.desktop', desktop)

    def test_vpn_engine_enabled_by_default_in_linux_and_android_release_candidates(self):
        unsigned = (ROOT / '.github/workflows/unsigned-candidate.yml').read_text()
        manual, reusable = unsigned.split('  workflow_call:', 1)
        self.assertRegex(manual, r'android-vpn:\n +description: [^\n]+\n +type: boolean\n +default: true')
        self.assertRegex(reusable.split('permissions:', 1)[0], r'android-vpn:\n +type: boolean\n +default: true')
        jobs = module('test-release-workflow').jobs(ROOT / '.github/workflows/unsigned-candidate.yml')
        for job in ('android-native', 'android-package'):
            self.assertIn("PATINA_VPN: ${{ inputs.android-vpn && '1' || '0' }}", jobs[job].split('    steps:', 1)[0])
        linux_step = jobs['package'].split('- name: Linux packages', 1)[1].split('\n      - ', 1)[0]
        self.assertIn("PATINA_VPN: '1'", linux_step)
        pkg_check = (ROOT / '.github/workflows/package-check.yml').read_text()
        pkg_linux_step = pkg_check.split('- name: Linux package installation and smoke tests', 1)[1].split('\n      - ', 1)[0]
        self.assertIn("PATINA_VPN: '1'", pkg_linux_step)

    def test_vpn_engine_is_enabled_in_windows_and_macos_packaging_and_candidates(self):
        def step(text, name):
            return text.split(f'- name: {name}', 1)[1].split('\n      - ', 1)[0]
        unsigned = (ROOT / '.github/workflows/unsigned-candidate.yml').read_text()
        for name in ('Build Windows installer', 'Check installation, launch and uninstall',
                     'Build, bundle and audit the unsigned macOS app', 'Check and smoke-test the unsigned macOS DMG'):
            self.assertIn("PATINA_VPN: '1'", step(unsigned, name), name)
        package_check = (ROOT / '.github/workflows/package-check.yml').read_text()
        for name in ('Build, bundle and audit the macOS app', 'Check macOS DMGs and smoke-test the transferred package'):
            self.assertIn("PATINA_VPN: '1'", step(package_check, name), name)
        windows = (ROOT / '.github/workflows/windows-package-check.yml').read_text()
        self.assertIn("PATINA_VPN: '1'", step(windows, 'Build and exercise the installer'))
        release = (ROOT / '.github/workflows/release.yml').read_text()
        self.assertIn("PATINA_VPN: '1'", step(release, 'macOS disk image'))
        self.assertIn("PATINA_VPN: '1'", step(release, 'Install, launch and uninstall the final Windows artifact'))

    def test_candidate_android_assembly_uses_the_native_matrix_result(self):
        expressions = module('test-release-workflow')
        workflow = ROOT / '.github/workflows/unsigned-candidate.yml'
        assembly = expressions.jobs(workflow)['android-package']
        condition = re.search(r'if: \$\{\{(.*?)\}\}', assembly)[1]
        self.assertIn('!cancelled()', condition)
        for result, cancelled, expected in (
                ('success', False, True), ('failure', False, False), ('skipped', False, False),
                ('cancelled', True, False), ('success', True, False)):
            with self.subTest(result=result, cancelled=cancelled):
                self.assertEqual(expressions.evaluate(condition, {
                    'needs': {'android-native': {'result': result}}, 'workflow_cancelled': cancelled,
                }), expected)

    def test_smoke_rust_profile_trials_are_manual_and_uncached(self):
        expressions = module('test-release-workflow')
        workflow = (ROOT / '.github/workflows/android-smoke.yml').read_text()
        called, dispatched = workflow.split('  workflow_dispatch:\n', 1)
        self.assertNotIn('rust-profile:', called)
        self.assertIn('options: [pinned, pinned-uncached, opt1-uncached]', dispatched)
        self.assertIn('default: pinned', dispatched)
        build = workflow.split('  build:\n', 1)[1].split('\n  streams:\n', 1)[0]
        self.assertIn("PATINA_SMOKE_RUST_PROFILE: ${{ inputs.rust-profile || 'pinned' }}", build)
        cache = build.split('uses: Swatinem/rust-cache@', 1)[1]
        condition = re.search(r'^        if: (.+)$', cache, re.M)[1]
        for profile in ('pinned', 'pinned-uncached', 'opt1-uncached'):
            for cold in (True, False):
                with self.subTest(profile=profile, cold=cold):
                    self.assertEqual(expressions.evaluate(condition, {
                        'inputs': {'cold': cold}, 'env': {'PATINA_SMOKE_RUST_PROFILE': profile},
                    }), not cold and profile == 'pinned')
        build_step = build.split('name: Build the development APK', 1)
        self.assertEqual(workflow.count('CARGO_PROFILE_RELEASE_OPT_LEVEL'), 1)
        self.assertEqual(workflow.count('CARGO_PROFILE_RUNNER_OPT_LEVEL'), 1)
        self.assertIn('if [[ "$PATINA_SMOKE_RUST_PROFILE" == opt1-uncached ]]; then\n'
                      '            export CARGO_PROFILE_RELEASE_OPT_LEVEL=1\n'
                      '            export CARGO_PROFILE_RUNNER_OPT_LEVEL=1\n'
                      '          fi', build_step[1])
        self.assertEqual(build_step[1].count('./gradlew'), 1)
        self.assertIn('IPTV_DEBUG_SIGNED_RELEASE=1 ./gradlew --no-daemon '
                      'testDebugUnitTest lintDebug assembleDebug assembleDirectRelease', build_step[1])

    def test_smoke_streams_are_encoded_beside_the_apk_build_and_the_guide_just_in_time(self):
        workflow = (ROOT / '.github/workflows/android-smoke.yml').read_text()
        build = workflow.split('  build:\n', 1)[1].split('\n  streams:\n', 1)[0]
        streams = workflow.split('\n  streams:\n', 1)[1].split('\n  smoke:\n', 1)[0]
        smoke = workflow.split('\n  smoke:\n', 1)[1]
        # The APK build no longer waits for the encoder.
        self.assertNotIn('make-hls-fixtures.sh', build)
        self.assertNotIn('make-iptv-fixtures.py', build)
        self.assertNotIn('needs:', streams.split('    steps:', 1)[0])
        # Streams depend only on their script and are reused while it is unchanged.
        self.assertIn("printf '%s\\n' \"$STREAMS_ARGS\"; cat tools/make-hls-fixtures.sh; } | sha256sum", streams)
        self.assertIn('${ImageVersion:-unversioned}', streams)
        self.assertIn('STREAMS_ARGS: --android-smoke', streams)
        self.assertIn('bash tools/make-hls-fixtures.sh $STREAMS_ARGS', streams)
        # The artifact is published before a bounded, non-fatal cache save.
        save = streams.index('actions/cache/save')
        self.assertLess(streams.index('name: android-smoke-streams'), save)
        self.assertIn('timeout-minutes: 5\n        continue-on-error: true', streams[save:])
        self.assertLess(streams.index('actions/cache/restore'), streams.index('bash tools/make-hls-fixtures.sh'))
        self.assertIn("if: steps.cache.outputs.cache-hit != 'true' && inputs.cold != true && github.ref == 'refs/heads/master'",
                      streams)
        self.assertNotIn('make-iptv-fixtures.py', streams)
        # The time-centred playlist and guide are made after both downloads, before serving.
        self.assertIn('needs: [build, streams]', smoke)
        guide = smoke.index('python3 -I tools/make-iptv-fixtures.py --channels 300')
        self.assertLess(smoke.index('name: android-smoke-streams'), guide)
        self.assertLess(smoke.index('name: android-smoke-input'), guide)
        self.assertLess(guide, smoke.index('tools/mock-server.py 8089 fixtures/hls'))
        self.assertIn('path: hosts/android/app/build/outputs/apk/debug\n', smoke)

    def test_large_epg_case_is_not_silently_omitted(self):
        script = (ROOT / "tools/ci/import-stress.sh").read_text()
        self.assertIn("--release", script)
        self.assertIn("--test memory", script)
        self.assertIn("--include-ignored", script)
        self.assertNotIn("catalog_stream_memory::", script)

    @unittest.skipUnless(shutil.which("bash"), "the import stress script uses Bash")
    def test_import_stress_classifies_failures(self):
        script = ROOT / "tools/ci/import-stress.sh"
        cases = (
            ("build", "compiler error", 0, "build failed"),
            ("build", "error in source line: allocation budget exceeded:", 0, "build failed"),
            ("build", "cc: fatal error: Killed signal terminated program cc1", 1, "Runner OOM recorded"),
            ("test", "allocation budget exceeded: Rust measured 11 bytes, limit < 10 bytes", 0,
             "exceeded an allocation budget"),
            ("test", "signal: 9 (SIGKILL)", 1, "Runner OOM recorded"),
            ("test", "signal: 9 (SIGKILL)", 0, "Runner OOM could not be confirmed"),
            ("test", "unexpected row count", 0, "test failed"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            vmstat = Path(tmp) / "vmstat"
            cargo = Path(tmp) / "cargo"
            cargo.write_text(textwrap.dedent("""\
                #!/usr/bin/env bash
                case "$*" in *--no-run) phase=build ;; *) phase=test ;; esac
                if [ "$phase" = "$FAIL_PHASE" ]; then
                  printf 'oom_kill %s\n' "$OOM_COUNT" > "$PATINA_MEMORY_VMSTAT"
                  echo "$DIAGNOSTIC" >&2
                  exit 101
                fi
                """))
            cargo.chmod(0o755)
            for phase, diagnostic, kills, annotation in cases:
                with self.subTest(phase=phase, diagnostic=diagnostic, kills=kills):
                    vmstat.write_text("oom_kill 0\n")
                    result = subprocess.run(["bash", str(script)], capture_output=True, text=True, check=False,
                                            env=os.environ | {"PATH": tmp + os.pathsep + os.environ["PATH"],
                                                              "PATINA_MEMORY_VMSTAT": str(vmstat),
                                                              "FAIL_PHASE": phase, "DIAGNOSTIC": diagnostic,
                                                              "OOM_COUNT": str(kills)})
                    self.assertEqual(result.returncode, 101, result.stdout + result.stderr)
                    self.assertIn(diagnostic, result.stdout)
                    errors = [line for line in result.stdout.splitlines() if line.startswith("::error::")]
                    self.assertEqual(len(errors), 1, result.stdout)
                    self.assertIn(annotation, errors[0])

    @unittest.skipUnless(shutil.which("bash"), "the import stress script uses Bash")
    def test_import_stress_preflight_skips_apt_only_when_the_probes_pass(self):
        setup = (ROOT / ".github/actions/setup/action.yml").read_text()
        step = setup.split("    - name: Preflight import stress build tools\n", 1)[1].split("    # Archives", 1)[0]
        preflight = textwrap.dedent(step.split("      run: |\n", 1)[1])
        apt = setup.split("    - name: Identify the Linux packages\n", 1)[1].split("    # Saved here", 1)[0]
        self.assertEqual(apt.count("steps.store.outputs.ready != 'true'"), 2)
        self.assertIn('bash tools/ci/apt-install.sh', apt)
        self.assertLess(apt.index('bash tools/ci/apt-install.sh'), apt.index('import-stress.sh --preflight'))
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            output = directory / "output"
            for tool in ("cc", "ar", "ranlib", "make", "clang", "cmake", "ninja", "pkg-config", "perl"):
                path = directory / tool
                path.write_text('#!/usr/bin/env bash\n'
                                'if [ "${0##*/}" = cc ] && [ "$1" = -x ]; then\n'
                                '  cat >/dev/null\n'
                                '  printf "#!/usr/bin/env bash\\nexit 0\\n" > "$5"\n'
                                '  chmod +x "$5"\n'
                                'fi\n'
                                '[ "${0##*/}" != "$MISSING" ]\n')
                path.chmod(0o755)
            for missing in ("", "ninja", "cc", "perl", "ranlib"):
                with self.subTest(missing=missing):
                    output.write_text("")
                    result = subprocess.run(["bash", "-e", "-c", preflight], cwd=ROOT,
                                            capture_output=True, text=True, check=True,
                                            env=os.environ | {"PATH": tmp + os.pathsep + os.environ["PATH"],
                                                              "MISSING": missing, "GITHUB_OUTPUT": str(output)})
                    self.assertEqual(output.read_text(), "" if missing else "ready=true\n", result.stdout + result.stderr)

    def test_linux_tools_are_built_once_for_consumers_and_never_in_release_validation(self):
        expressions = module('test-release-workflow')
        files = ROOT / '.github/workflows'
        validation = expressions.jobs(files / 'validation.yml')
        tools = validation['tools']
        self.assertIn("inputs.tier != 'release'", tools)
        self.assertIn('uses: ./.github/workflows/ci-tools.yml', tools)
        self.assertIn("needs.plan.outputs.linux-cli-ready != 'true'", tools)
        for lane in ('packages', 'smoke', 'candidate'):
            self.assertIn('needs: [plan, tools]', validation[lane])
            self.assertIn("prepared-linux-tools: ${{ needs.tools.outputs.cli-ready == 'true' }}", validation[lane])
            self.assertIn("!cancelled()", validation[lane])
            self.assertNotIn("needs.tools.result == 'success'", validation[lane])
        builder = (files / 'ci-tools.yml').read_text()
        self.assertIn("continue-on-error: true", builder)
        self.assertIn("uses: ./.github/actions/nsh-cli", builder)
        self.assertNotIn("uses: ./.github/actions/android", builder)
        for name in ('nsh-cli', 'android', 'cargo-tool'):
            action = (ROOT / f'.github/actions/{name}/action.yml').read_text()
            self.assertIn("github.workflow != 'Release'", action)

    def test_candidate_notices_and_sbom_build_tools_from_source(self):
        candidate = (ROOT / ".github/workflows/unsigned-candidate.yml").read_text()
        tool_steps = re.findall(r"uses: \./\.github/actions/cargo-tool\n(.*?)(?=\n      - |$)", candidate, flags=re.DOTALL)
        self.assertEqual(len(tool_steps), 4)
        for step in tool_steps:
            self.assertIn("cache: 'false'", step)

    def test_real_gtk_checks_are_in_ordinary_linux_pr_validation(self):
        checks = module("check-plan")
        steps = {step["name"]: step["argv"] for step in checks.plan(tier="pr")}
        for name, test in (("native-gtk-lifecycle", checks.GTK_LIFECYCLE),
                           ("native-gtk-back-input", checks.GTK_BACK_INPUT)):
            with self.subTest(name=name):
                command = steps[name]
                self.assertIn("tools/ci/run-xvfb.py", command)
                self.assertIn(test, command)
                self.assertIn("--ignored", command)
                self.assertIn("--exact", command)
                self.assertEqual(command[command.index("--features") + 1], checks.COVERAGE_FEATURES)

    def test_advisories_output_reaches_host_packages_and_android_workflows(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        self.assertIn("advisories: ${{ steps.select.outputs.advisories }}", validation)
        for job, next_job in (("host", "ios"), ("android", "packages"), ("packages", "windows-package")):
            block = validation.split(f"  {job}:\n", 1)[1].split(f"  {next_job}:\n", 1)[0]
            self.assertIn("advisories: ${{ needs.plan.outputs.advisories == 'true' }}", block, job)
        for name in ("ci", "package-check", "android"):
            text = (ROOT / f".github/workflows/{name}.yml").read_text()
            self.assertIn("IPTV_DENY_ADVISORIES: ${{ inputs.advisories }}", text, name)

    def test_gate_has_checks_read_and_token_to_diagnose_unacquired_macos_runners(self):
        validation = (ROOT / ".github/workflows/validation.yml").read_text()
        permissions = validation.split("\npermissions:\n", 1)[1].split("\nconcurrency:\n", 1)[0]
        self.assertIn("  checks: read", permissions)
        gate_job = validation.split("  validation:\n", 1)[1].split("  protected-contexts:", 1)[0]
        self.assertIn("GH_TOKEN: ${{ github.token }}", gate_job)

    def test_package_check_writes_first_stage_macos_dmg_outside_dist(self):
        packages = (ROOT / ".github/workflows/package-check.yml").read_text()
        step = packages.split("- name: Check macOS DMGs and smoke-test the transferred package\n", 1)[1].split(
            "      - name:", 1)[0]
        self.assertIn('IPTV_DMG_PATH="$RUNNER_TEMP/prepare-dmg/Patina-$VERSION-macos-arm64.dmg"', step)
        self.assertIn("IPTV_SIGNING_STAGE=1 bash tools/ci/package-macos.sh", step)
        self.assertNotIn("IPTV_DMG_PATH", step.split("IPTV_SIGNING_STAGE=1", 1)[1])


class FuzzCommand(unittest.TestCase):
    def test_unknown_duplicate_or_shell_target_is_rejected_before_any_build(self):
        fuzz = module("run-fuzz")
        for selection in ('["unknown"]', '["m3u", "m3u"]', '["m3u; true"]', '"m3u"', '[1]'):
            with self.subTest(selection=selection), self.assertRaises(ValueError):
                fuzz.command({"TARGETS": selection, "SECONDS_PER_TARGET": "30"})
        for seconds in ("0", "301", "bad"):
            with self.assertRaises(ValueError):
                fuzz.command({"SECONDS_PER_TARGET": seconds})
        self.assertEqual(fuzz.command({"TARGETS": '["m3u"]', "SECONDS_PER_TARGET": "30"}),
                         ["bash", "tools/ci/fuzz-imports.sh", "30", "m3u"])
        self.assertEqual(len(fuzz.command({"TARGETS": "[]"})), 12)


class PublicArtifacts(unittest.TestCase):
    def test_record_uses_tagged_candidate_after_verifying_publisher_provenance(self):
        verifier = module("verify-public-release")
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            candidate, publisher = "a" * 40, "b" * 40
            repo, tag, ref = "synthetic/repo", "v1.0.0", "refs/heads/master"
            self.assertEqual(verifier.release_commit(directory, repo, tag, candidate, f"refs/tags/{tag}"), candidate)
            (directory / "Patina-1.0.0-android-tablet-tv.apk").write_bytes(b"synthetic")
            manifest = {"repository": repo, "tag": tag, "sha": candidate, "publisher": {"ref": ref, "sha": publisher}}
            (directory / "candidate-manifest.json").write_text(json.dumps(manifest))
            verifier.release.write_checksums(directory)
            runner = Mock()
            verifier.verify(directory, repo, publisher, ref, runner)
            for call in runner.call_args_list:
                self.assertIn(publisher, call.args[0])
            commit = verifier.release_commit(directory, repo, tag, publisher, ref)
            record = verifier.package_record(directory, repo, tag, commit, directory)
            self.assertEqual(record["commit"], candidate)
            with self.assertRaisesRegex(ValueError, "promotion manifest"):
                verifier.release_commit(directory, repo, tag, candidate, ref)

    def test_update_record_only_lists_available_viewer_packages_for_the_exact_version(self):
        verifier = module("verify-public-release")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            dist = root / "packages"
            dist.mkdir()
            for name in ("Patina-9.8.7-android-tablet-tv.apk", "Patina-9.8.7-android-tablet-tv.aab",
                         "Patina-9.8.6-macos-arm64.dmg", "Patina-9.8.7-sbom.cdx.json"):
                (dist / name).write_bytes(b"synthetic")
            signing = root / "signing"
            record = verifier.package_record(dist, "synthetic/repo", "v9.8.7", "a" * 40, signing)
            self.assertEqual(len(record["packages"]), 1)
            apk, = record["packages"]
            self.assertEqual(apk["versionCode"], 100_800_799)
            self.assertEqual(apk["architectures"], ["arm64-v8a", "armeabi-v7a"])
            self.assertEqual(apk["url"], "https://github.com/synthetic/repo/releases/download/v9.8.7/Patina-9.8.7-android-tablet-tv.apk")
            self.assertEqual(apk["length"], len(b"synthetic"))
            self.assertEqual(apk["sha256"], hashlib.sha256(b"synthetic").hexdigest())
            for suffix in ("windows-x86_64-setup.exe", "macos-arm64.dmg", "linux-x86_64.AppImage",
                           "linux-x86_64.deb", "linux-x86_64.rpm", "linux-x86_64.pkg.tar.zst"):
                (dist / f"Patina-9.8.7-{suffix}").write_bytes(b"synthetic desktop")
            with self.assertRaisesRegex(SystemExit, "no signing record"):
                verifier.package_record(dist, "synthetic/repo", "v9.8.7", "a" * 40, signing)
            verifier.release.record_signing("windows", "unsigned", signing)
            verifier.release.record_signing("macos", "signed", signing)
            record = verifier.package_record(dist, "synthetic/repo", "v9.8.7", "a" * 40, signing)
            by_kind = {p["format"]: p for p in record["packages"]}
            self.assertEqual(set(by_kind), {"apk", "exe", "dmg", "appimage", "deb", "rpm", "pacman"})
            self.assertEqual(by_kind["exe"]["signing"], "preview")
            self.assertEqual(by_kind["dmg"]["signing"], "signed")
            with self.assertRaisesRegex(ValueError, "no supported"):
                verifier.package_record(dist, "synthetic/repo", "v9.8.8", "a" * 40, signing)

    def test_public_verification_rejects_modified_or_extra_assets_before_attestation(self):
        verifier = module("verify-public-release")
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            artifact = directory / "Synthetic.tar.gz"
            artifact.write_bytes(b"synthetic package bytes")
            verifier.release.write_checksums(directory)
            runner = Mock()
            verifier.verify(directory, "synthetic/repo", "a" * 40, "refs/tags/v1.0.0", runner)
            self.assertEqual(runner.call_count, 2, "both package and checksum file need provenance")
            for call in runner.call_args_list:
                self.assertIn("--source-digest", call.args[0])
                self.assertIn("a" * 40, call.args[0])
                self.assertIn("refs/tags/v1.0.0", call.args[0])
            runner.reset_mock()
            artifact.write_bytes(b"modified")
            with self.assertRaises(SystemExit):
                verifier.verify(directory, "synthetic/repo", "a" * 40, "refs/tags/v1.0.0", runner)
            runner.assert_not_called()
            verifier.release.write_checksums(directory)
            (directory / "extra.txt").write_text("unlisted")
            with self.assertRaises(SystemExit):
                verifier.verify(directory, "synthetic/repo", "a" * 40, "refs/tags/v1.0.0", runner)

    def test_a_new_release_needs_the_permanent_apk_and_an_older_one_still_verifies(self):
        verifier = module("verify-public-release")
        versioned, permanent = "Patina-9.8.7-android-tablet-tv.apk", "Patina-android.apk"
        for files, new, accepted in (
                ({versioned: b"apk", permanent: b"apk"}, True, True),
                ({versioned: b"apk"}, True, False),
                ({versioned: b"apk", permanent: b"other"}, True, False),
                ({versioned: b"apk"}, False, True)):
            with self.subTest(files=files, new=new), tempfile.TemporaryDirectory() as temporary:
                record = Path(temporary) / "record.json"

                def download(command, check):
                    directory = Path(command[command.index("--dir") + 1])
                    for name, data in files.items():
                        (directory / name).write_bytes(data)

                arguments = ["verify-public-release.py", "v9.8.7", "a" * 40, "refs/tags/v9.8.7"]
                if new:
                    arguments += ["--update-record", str(record), "--signing-directory", temporary]
                with patch("sys.argv", arguments), patch.dict(os.environ, GH_REPO="synthetic/repo"), \
                        patch.object(verifier.subprocess, "run", download), patch.object(verifier, "verify"), \
                        patch.object(verifier, "check_manifest"), patch.object(verifier.appcast, "check_public"):
                    if accepted:
                        self.assertEqual(verifier.main(), 0)
                    else:
                        with self.assertRaisesRegex(SystemExit, permanent):
                            verifier.main()
                self.assertEqual(record.exists(), new and accepted)


if __name__ == "__main__":
    unittest.main()
