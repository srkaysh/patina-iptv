#!/usr/bin/env python3
"""Unit tests for tools/ci/boundary-delay-sweep.py and its workflow contract."""
from __future__ import annotations

import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


def load_sweep():
    spec = importlib.util.spec_from_file_location(
        "boundary_delay_sweep",
        ROOT / "tools/ci/boundary-delay-sweep.py",
    )
    mod = importlib.util.module_from_spec(spec)
    # Register in sys.modules before exec so @dataclass can resolve annotations.
    import sys
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


sweep = load_sweep()


class ChangedFileMapping(unittest.TestCase):
    def test_casting_screen_maps_to_cast_and_source_preparation(self):
        pairs = sweep.map_changed_files(["crates/iptv-app/src/stores/cast.rs"])
        self.assertIn(("casting", "cast"), pairs)
        self.assertIn(("casting", "source_preparation"), pairs)
        self.assertIn(("ipad_windows", "source_preparation"), pairs)
        self.assertIn(("multiview_menu", "source_preparation"), pairs)

    def test_shared_recordings_maps_to_playback_delay_modules(self):
        pairs = sweep.map_changed_files(["crates/iptv-runtime/src/recordings/shared.rs"])
        modules = {mod for mod, _ in pairs}
        ops = {op for _, op in pairs}
        self.assertEqual(
            ops, {"source_preparation", "playback_retirement", "live_viewing_capacity"}
        )
        for module in ("cov_nav", "guide_player_windows"):
            self.assertIn((module, "playback_retirement"), pairs)
            self.assertIn((module, "live_viewing_capacity"), pairs)
        self.assertTrue({"casting", "ipad_windows", "multiview_menu", "tv_player", "recordings"} <= modules)

    def test_app_test_file_maps_directly_and_skips_non_scenarios(self):
        pairs = sweep.map_changed_files([
            "crates/iptv-app/tests/app/casting.rs",
            "crates/iptv-app/tests/app/store_latency.rs",
            "crates/iptv-app/tests/app/architecture.rs",
            "crates/iptv-app/tests/app/isolated.rs",
            "crates/iptv-app/tests/app/catalog_lint.rs",
        ])
        self.assertIn(("casting", "cast"), pairs)
        self.assertIn(("casting", "source_preparation"), pairs)
        self.assertIn(("store_latency", "store_results"), pairs)
        modules = {mod for mod, _ in pairs}
        self.assertNotIn("architecture", modules)
        self.assertNotIn("isolated", modules)
        self.assertNotIn("catalog_lint", modules)

    def test_unrelated_files_produce_no_targets(self):
        pairs = sweep.map_changed_files([
            "README.md",
            "docs/development.md",
            "tools/ci/lint.sh",
            "hosts/android/app/build.gradle.kts",
        ])
        self.assertEqual(pairs, [])

    def test_duplicate_mappings_are_deduplicated_in_order(self):
        pairs = sweep.map_changed_files([
            "crates/iptv-app/src/stores/cast.rs",
            "crates/iptv-runtime/src/cast/pairing.rs",
            "crates/iptv-app/tests/app/casting.rs",
        ])
        self.assertEqual(len(pairs), len(set(pairs)))

    def test_iptv_net_vod_library_and_import_paths_map_to_expected_seams(self):
        resolver_pairs = sweep.map_changed_files(["crates/iptv-net/src/public_resolver.rs"])
        self.assertEqual(
            resolver_pairs,
            [
                ("boundary_delay", "dns"),
                ("foundation_repair", "dns"),
                ("phone_windows", "dns"),
                ("stalker_cancel", "dns"),
            ],
        )

        dns_delay_pairs = sweep.map_changed_files(["crates/iptv-net/src/dns_delay.rs"])
        self.assertEqual(dns_delay_pairs, resolver_pairs)

        client_pairs = sweep.map_changed_files(["crates/iptv-net/src/client.rs"])
        self.assertIn(("foundation_repair", "dns"), client_pairs)
        self.assertIn(("cold_start_slow_provider", "source_preparation"), client_pairs)
        self.assertNotIn(("boundary_delay", "dns"), client_pairs)
        self.assertNotIn(("guide_check_recovery", "dns"), client_pairs)

        playback_net_pairs = sweep.map_changed_files(["crates/iptv-net/src/playback/hls.rs"])
        self.assertIn(("tv_player", "source_preparation"), playback_net_pairs)
        self.assertIn(("recordings", "source_preparation"), playback_net_pairs)
        self.assertNotIn(("boundary_delay", "dns"), playback_net_pairs)

        vod_test_only = sweep.map_changed_files(["crates/iptv-app/tests/app/vod_library.rs"])
        self.assertEqual(
            vod_test_only,
            [
                ("vod_library", "source_preparation"),
                ("vod_library", "store_results"),
            ],
        )
        self.assertIn("vod_library", sweep.NIGHTLY_SWEEP_TARGETS["source_preparation"])
        self.assertIn("vod_library", sweep.NIGHTLY_SWEEP_TARGETS["store_results"])

        for vod_path in (
            "crates/iptv-runtime/src/vod.rs",
            "crates/iptv-runtime/src/vod/catalog.rs",
            "crates/iptv-import/src/on_demand.rs",
            "crates/iptv-runtime/src/storage.rs",
        ):
            with self.subTest(vod_path=vod_path):
                pairs = sweep.map_changed_files([vod_path])
                self.assertIn(("vod_library", "store_results"), pairs)
                self.assertIn(("vod_library", "source_preparation"), pairs)

        boundary_test_pairs = sweep.map_changed_files(["crates/iptv-app/tests/app/boundary_delay.rs"])
        self.assertEqual(
            [op for mod, op in boundary_test_pairs if mod == "boundary_delay"],
            list(sweep.KNOWN_OPERATIONS),
        )

        for path in (
            "crates/iptv-runtime/src/data/progress.rs",
            "crates/iptv-runtime/src/data/refresh_scheduler.rs",
            "crates/iptv-runtime/src/import_state.rs",
            "crates/iptv-runtime/src/guides.rs",
            "crates/iptv-import/src/catalog.rs",
        ):
            with self.subTest(path=path):
                pairs = sweep.map_changed_files([path])
                self.assertIn(("cold_start", "import_publication"), pairs)
                self.assertIn(("library_refresh", "import_publication"), pairs)

        non_import_data_pairs = sweep.map_changed_files(["crates/iptv-runtime/src/data/pages.rs"])
        self.assertIn(("vod_library", "store_results"), non_import_data_pairs)
        self.assertNotIn(("cold_start", "import_publication"), non_import_data_pairs)

    def test_all_configured_modules_and_rule_paths_exist_in_repo(self):
        for op, modules in sweep.NIGHTLY_SWEEP_TARGETS.items():
            for module in modules:
                with self.subTest(operation=op, module=module):
                    self.assertTrue(
                        (ROOT / f"crates/iptv-app/tests/app/{module}.rs").is_file(),
                        f"missing app scenario module: {module}",
                    )
        for rule in sweep.CHANGED_FILE_RULES:
            for module in rule.modules:
                with self.subTest(rule=rule.prefixes[0], module=module):
                    self.assertTrue(
                        (ROOT / f"crates/iptv-app/tests/app/{module}.rs").is_file(),
                        f"missing mapped module: {module}",
                    )
            for prefix in rule.prefixes:
                with self.subTest(prefix=prefix):
                    target = ROOT / prefix.rstrip("/")
                    self.assertTrue(target.exists(), f"missing mapped source path: {prefix}")


class TargetPlanning(unittest.TestCase):
    def test_parse_delay_list_and_operations(self):
        self.assertEqual(sweep.parse_delay_list("250, 1000, 250"), [250, 1000])
        self.assertEqual(sweep.parse_operations("all", "nightly"), sweep.DEFAULT_NIGHTLY_OPERATIONS)
        self.assertEqual(sweep.parse_operations("all", "pr"), sweep.KNOWN_OPERATIONS)
        self.assertEqual(sweep.parse_operations("cast,source_preparation", "nightly"), ("cast", "source_preparation"))
        with self.assertRaises(ValueError):
            sweep.parse_delay_list("abc")
        with self.assertRaises(ValueError):
            sweep.parse_operations("nonexistent_seam", "nightly")

    def test_build_targets_nightly_with_and_without_filter(self):
        targets = sweep.build_targets(
            mode="nightly",
            delays_ms=[250, 1000],
            operations=("cast",),
        )
        self.assertEqual(len(targets), 2)
        self.assertEqual([(t.module, t.operation, t.delay_ms) for t in targets], [
            ("casting", "cast", 250),
            ("casting", "cast", 1000),
        ])

        filtered = sweep.build_targets(
            mode="nightly",
            delays_ms=[250],
            operations=("cast",),
            filter_expr="casting::airplay_handoff",
        )
        self.assertEqual(len(filtered), 1)
        self.assertEqual(filtered[0].filter_expr, "casting::airplay_handoff")
        self.assertEqual(filtered[0].module, "casting")

    def test_build_cargo_command_and_env(self):
        target = sweep.SweepTarget(
            module="casting",
            filter_expr="casting::",
            operation="cast",
            delay_ms=250,
            phase="native.load",
        )
        cmd = sweep.build_cargo_command(target, test_threads=4)
        self.assertIn("--locked", cmd)
        self.assertIn("iptv-runtime/test-support,iptv-app/test-support", cmd)
        self.assertIn("--test", cmd)
        self.assertIn("app", cmd)
        self.assertIn("casting::", cmd)
        self.assertIn("--test-threads=4", cmd)

        log_dir = Path("/tmp/synthetic-logs")
        env = sweep.build_target_env(
            target,
            log_dir,
            base_env={
                "PATH": "/usr/bin",
                "IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE": "9",
                "IPTV_TEST_BOUNDARY_DELAY_SEED": "42",
                "IPTV_TEST_BOUNDARY_DELAY": "ms=1",
            },
        )
        self.assertEqual(env[sweep.DELAY_MS_ENV], "250")
        self.assertEqual(env[sweep.OPERATION_SELECTOR_ENV], "cast")
        self.assertEqual(env[sweep.PHASE_SELECTOR_ENV], "native.load")
        self.assertEqual(env[sweep.LOG_ENV], str(log_dir))
        self.assertNotIn("IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE", env)
        self.assertNotIn("IPTV_TEST_BOUNDARY_DELAY_SEED", env)
        self.assertNotIn("IPTV_TEST_BOUNDARY_DELAY", env)


class HitClassification(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.log_dir = Path(self._tmp.name)

    def _write_jsonl(self, filename: str, records: list[dict | str]) -> None:
        lines = [
            rec if isinstance(rec, str) else json.dumps(rec)
            for rec in records
        ]
        (self.log_dir / filename).write_text("\n".join(lines) + "\n", encoding="utf-8")

    def test_zero_hits_is_classified_as_not_exercised_never_passed(self):
        target = sweep.SweepTarget("casting", "casting::", "cast", 250)
        stdout = (
            "running 2 tests\n"
            "test casting::scenario_alpha ... ok\n"
            "test casting::scenario_beta ... ok\n"
            "test result: ok. 2 passed; 0 failed; 0 ignored\n"
        )
        result = sweep.classify_target_run(target, 0, stdout, "", self.log_dir, duration_s=1.2)
        self.assertEqual(result["status"], "not_exercised")
        self.assertEqual(result["label"], "not exercised (0 hits)")
        self.assertFalse(result["exercised"])
        self.assertEqual(result["counts"]["passed_covered"], 0)
        self.assertEqual(result["counts"]["not_exercised"], 2)
        for sc in result["scenarios"]:
            self.assertEqual(sc["status"], "not_exercised")
            self.assertEqual(sc["label"], "not exercised (0 hits)")
            self.assertFalse(sc["covered"])
            self.assertFalse(sc["exercised"])

    def test_failed_target_with_zero_hits_is_marked_not_exercised(self):
        target = sweep.SweepTarget("stalker_cancel", "stalker_cancel::", "dns", 250)
        stdout = "test stalker_cancel::unrelated_race ... FAILED\n"
        result = sweep.classify_target_run(target, 101, stdout, "", self.log_dir, duration_s=2.0)
        self.assertEqual(result["status"], "failed")
        self.assertEqual(result["label"], "failed (not exercised, 0 hits)")
        self.assertFalse(result["exercised"])
        self.assertEqual(result["scenarios"][0]["label"], "failed (not exercised, 0 hits)")
        self.assertFalse(result["scenarios"][0]["exercised"])
        report = sweep.summarize_results("nightly", [result])
        md = sweep.render_markdown_summary(report)
        self.assertIn("### Not exercised (0 delayed calls)", md)
        self.assertIn("do not blame this operation", md)

    def test_mixed_covered_uncovered_and_failed_scenarios(self):
        self._write_jsonl("casting-scenario_covered.jsonl", [
            {
                "scenario": "casting::scenario_covered",
                "operation": "cast",
                "phase": "native.load",
                "occurrence": 1,
                "delay_ms": 250,
                "armed_at_ms": 1000,
                "outcome": "completed",
            },
            {
                "scenario": "casting::scenario_covered",
                "operation": "cast",
                "phase": "native.retire",
                "occurrence": 1,
                "delay_ms": 250,
                "armed_at_ms": 1300,
                "outcome": "cancelled",
            },
            # Different operation must not count toward 'cast' coverage.
            {
                "scenario": "casting::scenario_uncovered",
                "operation": "source_preparation",
                "phase": "cast_return",
                "surface": 0,
                "occurrence": 1,
                "delay_ms": 250,
                "armed_at_ms": 1400,
                "outcome": "completed",
            },
            "not-valid-json",
        ])
        target = sweep.SweepTarget("casting", "casting::", "cast", 250)
        stdout = (
            "test casting::scenario_covered ... ok\n"
            "test casting::scenario_uncovered ... ok\n"
            "test casting::scenario_failed ... FAILED\n"
            "test casting::scenario_ignored ... ignored\n"
        )
        result = sweep.classify_target_run(target, 101, stdout, "", self.log_dir, duration_s=3.4)
        self.assertEqual(result["status"], "failed")
        self.assertEqual(result["total_hits"], 2)
        self.assertEqual(result["completed_hits"], 1)
        self.assertEqual(result["cancelled_hits"], 1)
        self.assertEqual(result["malformed_log_lines"], 1)
        self.assertEqual(result["counts"], {
            "executed": 3,
            "passed_covered": 1,
            "not_exercised": 1,
            "failed": 1,
            "ignored": 1,
        })
        by_name = {s["scenario"]: s for s in result["scenarios"]}
        self.assertEqual(by_name["casting::scenario_covered"]["label"], "passed (covered)")
        self.assertEqual(by_name["casting::scenario_covered"]["phases"], ["native.load", "native.retire"])
        self.assertEqual(by_name["casting::scenario_uncovered"]["label"], "not exercised (0 hits)")
        self.assertEqual(by_name["casting::scenario_failed"]["label"], "failed (not exercised, 0 hits)")
        self.assertEqual(by_name["casting::scenario_ignored"]["label"], "ignored")

    def test_covered_pass_produces_markdown_and_json_summary(self):
        self._write_jsonl("ipad_windows-reauth.jsonl", [
            {
                "scenario": "ipad_windows::reauth",
                "operation": "source_preparation",
                "phase": "reauthorize",
                "surface": 0,
                "occurrence": 1,
                "delay_ms": 250,
                "armed_at_ms": 2000,
                "outcome": "completed",
            },
        ])
        target = sweep.SweepTarget("ipad_windows", "ipad_windows::", "source_preparation", 250)
        stdout = "test ipad_windows::reauth ... ok\n"
        result = sweep.classify_target_run(target, 0, stdout, "", self.log_dir, duration_s=0.8)
        self.assertEqual(result["status"], "passed")
        report = sweep.summarize_results("pr", [result], changed_files=["crates/iptv-runtime/src/recordings/shared.rs"])
        md = sweep.render_markdown_summary(report)
        self.assertIn("Boundary Delay Sweep (`pr`)", md)
        self.assertIn("passed (covered)", md)
        self.assertIn("`ipad_windows::`", md)
        self.assertNotIn("### New failures", md)
        self.assertNotIn("### Not exercised", md)


class CliExecution(unittest.TestCase):
    def test_cli_pr_mode_with_mocked_cargo_writes_json_and_step_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            log_root = tmp_path / "logs"
            json_out = tmp_path / "report.json"
            step_summary = tmp_path / "summary.md"

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True):
                # Write a hit record for one scenario, leave the second uncovered.
                log_dir = Path(env[sweep.LOG_ENV])
                log_dir.mkdir(parents=True, exist_ok=True)
                (log_dir / "casting-hit.jsonl").write_text(
                    json.dumps({
                        "scenario": "casting::hit_one",
                        "operation": env[sweep.OPERATION_SELECTOR_ENV],
                        "phase": "native.load",
                        "occurrence": 1,
                        "delay_ms": int(env[sweep.DELAY_MS_ENV]),
                        "armed_at_ms": 1234,
                        "outcome": "completed",
                    }) + "\n",
                    encoding="utf-8",
                )
                return subprocess.CompletedProcess(
                    cmd,
                    0,
                    stdout="test casting::hit_one ... ok\ntest casting::miss_one ... ok\n",
                    stderr="",
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(step_summary)}),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "pr",
                    "--changed-files", "crates/iptv-app/tests/app/casting.rs",
                    "--operation", "cast",
                    "--delay-ms", "250",
                    "--log-dir", str(log_root),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            self.assertEqual(rc, 0)
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["summary"]["scenarios_passed_covered"], 1)
            self.assertEqual(report["summary"]["scenarios_not_exercised"], 1)
            self.assertEqual(report["summary"]["scenarios_failed"], 0)
            summary_text = step_summary.read_text(encoding="utf-8")
            self.assertIn("passed (covered)", summary_text)
            self.assertIn("not exercised (0 hits)", summary_text)

    def test_report_only_returns_zero_on_failure_while_default_returns_one(self):
        def fake_fail(cmd, cwd=None, env=None, capture_output=True, text=True):
            return subprocess.CompletedProcess(
                cmd,
                101,
                stdout="test casting::racy_case ... FAILED\n",
                stderr="",
            )

        with tempfile.TemporaryDirectory() as tmp:
            known_file = Path(tmp) / "known.txt"
            known_file.write_text("", encoding="utf-8")
            for report_only, expected_rc in ((True, 0), (False, 1)):
                args = [
                    "--mode", "nightly",
                    "--operation", "cast",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", tmp,
                    "--skip-build",
                ]
                if report_only:
                    args.append("--report-only")
                with (
                    patch.object(sweep.subprocess, "run", side_effect=fake_fail),
                    patch("sys.stdout", new_callable=io.StringIO),
                ):
                    self.assertEqual(sweep.main(args), expected_rc)

    def test_triage_and_known_failures_matrix(self):
        """Exercise new failure, listed failure, passing listed test, 250ms-only failure, and 0-hit target."""
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text(
                "# synthetic known failures\n"
                "store_results alpha::known_flaky #711\n"
                "store_results alpha::now_fixed #712\n",
                encoding="utf-8",
            )
            json_out = tmp_path / "report.json"

            def write_hit(env: dict[str, str], scenario: str) -> None:
                log_dir = Path(env[sweep.LOG_ENV])
                log_dir.mkdir(parents=True, exist_ok=True)
                (log_dir / f"{scenario.replace('::', '-')}.jsonl").write_text(
                    json.dumps({
                        "scenario": scenario,
                        "operation": env[sweep.OPERATION_SELECTOR_ENV],
                        "phase": "result",
                        "occurrence": 1,
                        "delay_ms": int(env[sweep.DELAY_MS_ENV]),
                        "armed_at_ms": 100,
                        "outcome": "completed",
                    }) + "\n",
                    encoding="utf-8",
                )

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True):
                if "--list" in cmd:
                    return subprocess.CompletedProcess(
                        cmd,
                        0,
                        stdout=(
                            "alpha::new_race: test\n"
                            "alpha::known_flaky: test\n"
                            "alpha::now_fixed: test\n"
                            "alpha::only_250ms: test\n"
                            "beta::no_hits: test\n"
                            "architecture::ratchet: test\n"
                        ),
                        stderr="",
                    )
                delay = int(env[sweep.DELAY_MS_ENV])
                if "--exact" in cmd:
                    scenario = cmd[cmd.index("--") + 1]
                    self.assertEqual(delay, 60)
                    write_hit(env, scenario)
                    if scenario == "alpha::only_250ms":
                        return subprocess.CompletedProcess(cmd, 0, stdout=f"test {scenario} ... ok\n", stderr="")
                    return subprocess.CompletedProcess(cmd, 101, stdout=f"test {scenario} ... FAILED\n", stderr="")
                flt = cmd[cmd.index("--") + 1]
                if flt == "alpha::":
                    for sc in ("alpha::new_race", "alpha::known_flaky", "alpha::now_fixed", "alpha::only_250ms"):
                        write_hit(env, sc)
                    return subprocess.CompletedProcess(
                        cmd,
                        101,
                        stdout=(
                            "test alpha::new_race ... FAILED\n"
                            "test alpha::known_flaky ... FAILED\n"
                            "test alpha::now_fixed ... ok\n"
                            "test alpha::only_250ms ... FAILED\n"
                        ),
                        stderr="",
                    )
                if flt == "beta::":
                    # Deliberately write zero hit logs -> not exercised.
                    return subprocess.CompletedProcess(cmd, 0, stdout="test beta::no_hits ... ok\n", stderr="")
                raise AssertionError(f"unexpected filter {flt}")

            stdout_buf = io.StringIO()
            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}),
                patch("sys.stdout", stdout_buf),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--operation", "store_results",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            # Fails because alpha::new_race failed at 60 ms and is not listed.
            self.assertEqual(rc, 1)
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual([f["scenario"] for f in report["new_failures_at_60ms"]], ["alpha::new_race"])
            self.assertEqual(
                [(f["scenario"], f["issue"]) for f in report["known_failures_at_60ms"]],
                [("alpha::known_flaky", "#711")],
            )
            self.assertEqual([f["scenario"] for f in report["high_delay_only_failures"]], ["alpha::only_250ms"])
            self.assertEqual(
                [(w["scenario"], w["issue"]) for w in report["known_failure_warnings"]],
                [("alpha::now_fixed", "#712")],
            )
            beta_target = next(t for t in report["targets"] if t["module"] == "beta")
            self.assertEqual(beta_target["status"], "not_exercised")
            self.assertFalse(beta_target["exercised"])
            out_text = stdout_buf.getvalue()
            self.assertIn("::warning::Known boundary-delay failure passed: store_results alpha::now_fixed (#712)", out_text)
            self.assertIn("### Not exercised (0 delayed calls)", out_text)

            # Once alpha::new_race is listed too, the nightly run exits 0!
            known_file.write_text(
                "store_results alpha::new_race #799\n"
                "store_results alpha::known_flaky #711\n"
                "store_results alpha::now_fixed #712\n",
                encoding="utf-8",
            )
            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc_listed = sweep.main([
                    "--mode", "nightly",
                    "--operation", "store_results",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs-2"),
                    "--skip-build",
                ])
            self.assertEqual(rc_listed, 0)

    def test_store_results_list_parsing_sharding_and_known_failures_validation(self):
        mods = sweep.parse_app_test_list(
            "vod_library::one: test\n"
            "vod_library::two: test\n"
            "brand_new_module::case: test\n"
            "architecture::check: test\n"
            "headless::panic_guard_tests::ok: test\n"
        )
        self.assertEqual(mods, ("brand_new_module", "vod_library"))

        targets = [
            sweep.SweepTarget(f"mod_{i}", f"mod_{i}::", "store_results", 250)
            for i in range(7)
        ]
        combined = []
        for idx in (1, 2, 3):
            combined.extend(sweep.shard_targets(targets, sweep.parse_shard(f"{idx}/3")))
        self.assertEqual(sorted(t.module for t in combined), sorted(t.module for t in targets))

        with self.assertRaises(ValueError):
            sweep.parse_shard("0/3")
        with self.assertRaises(ValueError):
            sweep.parse_shard("4/3")
        with self.assertRaises(ValueError):
            sweep.parse_known_failures("bad_op mod::test #710\n")
        with self.assertRaises(ValueError):
            sweep.parse_known_failures("store_results mod::test 710\n")
        with self.assertRaises(ValueError):
            sweep.parse_known_failures("store_results no_module #710\n")
        with self.assertRaises(ValueError):
            sweep.parse_known_failures(
                "store_results mod::a #710\n"
                "store_results mod::a #711\n"
            )
        # The checked-in known-failures file must always parse cleanly.
        sweep.load_known_failures(sweep.DEFAULT_KNOWN_FAILURES_PATH)
        with self.assertRaises(ValueError):
            sweep.load_known_failures(Path("/nonexistent/boundary-delay-known-failures.txt"))

    def test_replayed_isolated_child_output_is_not_double_counted_or_retried(self):
        stdout = (
            "running 1 test\n"
            "test library_management::racy_case ... FAILED\n"
            "\n"
            "failures:\n"
            "\n"
            "---- library_management::racy_case stdout ----\n"
            "child stdout:\n"
            "running 1 test\n"
            "test library_management::racy_case ... FAILED\n"
            "test other_module::nested_child ... ok\n"
            "\n"
            "test result: FAILED. 0 passed; 1 failed; 0 ignored\n"
        )
        parsed = sweep.parse_cargo_test_output(stdout)
        self.assertEqual(parsed, [("library_management::racy_case", "FAILED")])

    def test_zero_hit_known_failure_does_not_warn_and_crash_is_untriaged(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text("dns stalker_cancel::zero_hit_case #712\n", encoding="utf-8")
            json_out = tmp_path / "report.json"

            calls = 0

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True):
                nonlocal calls
                calls += 1
                flt = cmd[cmd.index("--") + 1]
                if flt == "stalker_cancel::":
                    # Passes with 0 hits -> not exercised, must NOT emit passing warning.
                    return subprocess.CompletedProcess(
                        cmd, 0, stdout="test stalker_cancel::zero_hit_case ... ok\n", stderr=""
                    )
                if flt == "phone_windows::":
                    # Crashes with no FAILED line -> untriaged failure + saved logs.
                    return subprocess.CompletedProcess(
                        cmd, 134, stdout="aborted early\n", stderr="SIGABRT\n"
                    )
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO) as out_buf,
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--operation", "dns",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            self.assertEqual(rc, 1)
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["known_failure_warnings"], [])
            # Summary target counts must not double-count failed 0-hit targets.
            s = report["summary"]
            self.assertEqual(
                s["targets_passed"] + s["targets_not_exercised"] + s["targets_failed"],
                s["targets_total"],
            )
            self.assertEqual(len(report["new_failures_at_60ms"]), 1)
            crash = report["new_failures_at_60ms"][0]
            self.assertTrue(crash["untriaged"])
            self.assertEqual(crash["returncode"], 134)
            self.assertIn("without FAILED line (untriaged)", out_buf.getvalue())
            # Failed target saved stdout.log and stderr.log in its log_dir.
            phone_target = next(t for t in report["targets"] if t["module"] == "phone_windows")
            self.assertEqual(
                (Path(phone_target["log_dir"]) / "stderr.log").read_text(encoding="utf-8"),
                "SIGABRT\n",
            )

    def test_multi_delay_deduplicates_triage_and_clears_stale_hit_logs(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text("", encoding="utf-8")
            log_root = tmp_path / "logs"
            # Plant a stale hit log in a target's directory before running.
            stale_dir = log_root / "cast-250ms-casting"
            stale_dir.mkdir(parents=True)
            (stale_dir / "stale.jsonl").write_text(
                json.dumps({
                    "scenario": "casting::stale",
                    "operation": "cast",
                    "phase": "native.load",
                    "occurrence": 1,
                    "delay_ms": 250,
                    "armed_at_ms": 1,
                    "outcome": "completed",
                }) + "\n",
                encoding="utf-8",
            )

            triage_calls = []

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True):
                if "--exact" in cmd:
                    triage_calls.append(cmd[cmd.index("--") + 1])
                    return subprocess.CompletedProcess(
                        cmd, 0, stdout="test casting::flaky ... ok\n", stderr=""
                    )
                return subprocess.CompletedProcess(
                    cmd, 101, stdout="test casting::flaky ... FAILED\n", stderr=""
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--operation", "cast",
                    "--delay-ms", "250,1000",
                    "--known-failures", str(known_file),
                    "--log-dir", str(log_root),
                    "--skip-build",
                ])

            self.assertEqual(rc, 0)
            # Only triaged once across both 250 ms and 1000 ms runs.
            self.assertEqual(triage_calls, ["casting::flaky"])
            # Stale jsonl was cleared before the run.
            self.assertFalse((stale_dir / "stale.jsonl").exists())

    def test_plan_only_with_base_ref_on_synthetic_git_repo(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(repo),
                "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_AUTHOR_NAME": "Synthetic",
                "GIT_AUTHOR_EMAIL": "synthetic@example.test",
                "GIT_COMMITTER_NAME": "Synthetic",
                "GIT_COMMITTER_EMAIL": "synthetic@example.test",
            }
            subprocess.run(["git", "-C", str(repo), "init", "--quiet"], env=env, check=True)
            target_file = repo / "crates/iptv-app/src/stores/cast.rs"
            target_file.parent.mkdir(parents=True)
            target_file.write_text("// base\n", encoding="utf-8")
            subprocess.run(["git", "-C", str(repo), "add", "."], env=env, check=True)
            subprocess.run(["git", "-C", str(repo), "commit", "--quiet", "-m", "base"], env=env, check=True)
            base_sha = subprocess.run(
                ["git", "-C", str(repo), "rev-parse", "HEAD"],
                env=env,
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
            target_file.write_text("// changed\n", encoding="utf-8")
            subprocess.run(["git", "-C", str(repo), "commit", "--quiet", "-am", "change"], env=env, check=True)

            changed = sweep.changed_files_from_git(base_sha, root=repo)
            self.assertEqual(changed, ["crates/iptv-app/src/stores/cast.rs"])


class WorkflowContract(unittest.TestCase):
    def setUp(self):
        self.workflow = (ROOT / ".github/workflows/boundary-delay-sweep.yml").read_text(encoding="utf-8")

    def test_triggers_permissions_and_report_only_isolation(self):
        self.assertIn("schedule:", self.workflow)
        self.assertIn("cron:", self.workflow)
        self.assertIn("workflow_dispatch:", self.workflow)
        for field in ("operation:", "delay_ms:", "filter:"):
            self.assertIn(field, self.workflow)
        self.assertIn("pull_request:", self.workflow)
        self.assertIn("permissions: {}", self.workflow)
        self.assertIn("contents: read", self.workflow)
        self.assertNotIn("write", self.workflow)
        pr_block, nightly_block = self.workflow.split("  nightly-sweep:", 1)
        # PR sweeps stay report-only.
        self.assertIn("continue-on-error: true", pr_block)
        self.assertIn("--report-only", pr_block)
        # Nightly sweeps can fail on new 60 ms races and shard store_results.
        self.assertNotIn("continue-on-error: true", nightly_block)
        self.assertNotIn("--report-only", nightly_block)
        self.assertIn("shard: '1/3'", nightly_block)
        self.assertIn("shard: '3/3'", nightly_block)
        self.assertIn("name: unit", nightly_block)
        self.assertIn("target_kind: lib", nightly_block)
        self.assertIn("--target-kind", nightly_block)
        # Must stay strictly outside the required Validation merge gate.
        validation = (ROOT / ".github/workflows/validation.yml").read_text(encoding="utf-8")
        self.assertNotIn("boundary-delay-sweep", validation)

    def test_reuses_setup_and_uploads_artifacts_always_for_seven_days(self):
        self.assertIn("uses: ./.github/actions/setup", self.workflow)
        self.assertIn("uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02", self.workflow)
        self.assertIn("if: always()", self.workflow)
        self.assertIn("retention-days: 7", self.workflow)
        # Inputs are passed through env, never interpolated directly in shell run blocks.
        for run_block in re.findall(r"run: \|\n((?:          .*\n)+)", self.workflow):
            self.assertNotIn("${{", run_block)

    def test_known_operations_match_rust_seam_definitions_and_workflow_options(self):
        def strip_rust_comments(text: str) -> str:
            out = []
            i = 0
            n = len(text)
            block_depth = 0
            in_str = False
            while i < n:
                ch = text[i]
                nxt = text[i + 1] if i + 1 < n else ""
                if block_depth > 0:
                    if ch == "/" and nxt == "*":
                        block_depth += 1
                        i += 2
                    elif ch == "*" and nxt == "/":
                        block_depth -= 1
                        i += 2
                    else:
                        if ch == "\n":
                            out.append("\n")
                        i += 1
                    continue
                if in_str:
                    out.append(ch)
                    if ch == "\\" and i + 1 < n:
                        out.append(nxt)
                        i += 2
                        continue
                    if ch == '"':
                        in_str = False
                    i += 1
                    continue
                if ch == "/" and nxt == "/":
                    while i < n and text[i] != "\n":
                        i += 1
                    continue
                if ch == "/" and nxt == "*":
                    block_depth = 1
                    i += 2
                    continue
                if ch == '"':
                    in_str = True
                out.append(ch)
                i += 1
            return "".join(out)

        pattern = re.compile(
            r'(?:boundary_delay::wait(?:_cancellable)?|wait_boundary_delay)\(\s*"([a-z0-9_]+)"'
        )
        # Negative check: commented-out hooks must not be counted.
        commented = (
            '// boundary_delay::wait("ghost_line", "p").await;\n'
            '/* boundary_delay::wait("ghost_block", "p").await; */\n'
            'boundary_delay::wait("real_seam", "p").await;\n'
        )
        self.assertEqual(pattern.findall(strip_rust_comments(commented)), ["real_seam"])

        rust_seams = set()
        for file in sorted((ROOT / "crates").rglob("*.rs")):
            if file.name in ("boundary_delay.rs", "dns_delay.rs"):
                continue
            code = strip_rust_comments(file.read_text(encoding="utf-8"))
            rust_seams.update(pattern.findall(code))
        dns_code = strip_rust_comments(
            (ROOT / "crates/iptv-net/src/dns_delay.rs").read_text(encoding="utf-8")
        )
        if re.search(r'"dns"', dns_code):
            rust_seams.add("dns")
        self.assertEqual(
            set(sweep.KNOWN_OPERATIONS),
            rust_seams,
            "boundary-delay-sweep.py KNOWN_OPERATIONS drifted from Rust seam names",
        )
        self.assertEqual(set(sweep.DEFAULT_NIGHTLY_OPERATIONS), rust_seams)
        options_block = self.workflow.split("options:\n", 1)[1].split("      delay_ms:", 1)[0]
        workflow_ops = set(re.findall(r"^\s+-\s+([a-z0-9_]+)\s*$", options_block, re.M)) - {"all"}
        self.assertEqual(workflow_ops, rust_seams)

    def test_nightly_matrix_slices_cover_all_default_nightly_operations(self):
        _, nightly_block = self.workflow.split("  nightly-sweep:", 1)
        matrix_block = nightly_block.split("matrix:\n", 1)[1].split("    steps:\n", 1)[0]
        app_slice_ops: set[str] = set()
        slice_blocks = re.split(r"(?=^\s+-\s+name:\s+)", matrix_block, flags=re.M)
        for block in slice_blocks:
            if not re.match(r"^\s+-\s+name:\s+", block):
                continue
            kind_match = re.search(r"^\s+target_kind:\s+(\S+)\s*$", block, re.M)
            ops_match = re.search(r"^\s+operations:\s+(\S+)\s*$", block, re.M)
            self.assertIsNotNone(kind_match, f"missing target_kind in slice:\n{block}")
            self.assertIsNotNone(ops_match, f"missing operations in slice:\n{block}")
            if kind_match.group(1) == "app":
                ops = [op.strip() for op in ops_match.group(1).split(",") if op.strip()]
                self.assertEqual(len(ops), len(set(ops)), f"duplicate operations in slice:\n{block}")
                app_slice_ops.update(ops)
        self.assertEqual(
            app_slice_ops,
            set(sweep.DEFAULT_NIGHTLY_OPERATIONS),
            "nightly-sweep app matrix slices drifted from DEFAULT_NIGHTLY_OPERATIONS",
        )


class LibUnitSweep(unittest.TestCase):
    def test_build_cargo_command_and_pr_selection_for_lib_targets(self):
        target = sweep.SweepTarget(
            module="lib",
            filter_expr="",
            operation="store_results",
            delay_ms=250,
            kind="lib",
            timeout_s=300,
        )
        cmd = sweep.build_cargo_command(target, test_threads=6)
        self.assertIn("--lib", cmd)
        self.assertNotIn("--test", cmd)
        self.assertIn("--format=pretty", cmd)
        self.assertIn("--test-threads=6", cmd)
        self.assertEqual(cmd[cmd.index("--") + 1], "--format=pretty")

        exact_target = sweep.SweepTarget(
            module="lib",
            filter_expr="stores::fakes::external_player_test",
            operation="store_results",
            delay_ms=250,
            exact=True,
            kind="lib",
            timeout_s=90,
        )
        exact_cmd = sweep.build_cargo_command(exact_target, test_threads=1)
        self.assertIn("--lib", exact_cmd)
        self.assertIn("stores::fakes::external_player_test", exact_cmd)
        self.assertIn("--exact", exact_cmd)
        self.assertIn("--test-threads=1", exact_cmd)

        pr_targets = sweep.build_targets(
            mode="pr",
            delays_ms=[250],
            operations=sweep.KNOWN_OPERATIONS,
            changed_files=["crates/iptv-app/src/theme.rs"],
        )
        self.assertEqual(len(pr_targets), 1)
        self.assertEqual(pr_targets[0].kind, "lib")
        self.assertEqual(pr_targets[0].operation, "store_results")
        self.assertEqual(pr_targets[0].timeout_s, sweep.DEFAULT_LIB_TIMEOUT_S)

        rt_targets = sweep.build_targets(
            mode="pr",
            delays_ms=[250],
            operations=sweep.KNOWN_OPERATIONS,
            changed_files=["crates/iptv-runtime/src/lib.rs"],
        )
        self.assertTrue(any(t.kind == "lib" and t.operation == "store_results" for t in rt_targets))

        unrelated = sweep.build_targets(
            mode="pr",
            delays_ms=[250],
            operations=sweep.KNOWN_OPERATIONS,
            changed_files=["docs/development.md"],
        )
        self.assertEqual(unrelated, [])

    def test_lib_prefix_solo_rerun_at_250ms_and_known_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text(
                "store_results lib::stores::fakes::known_case #727\n",
                encoding="utf-8",
            )
            json_out = tmp_path / "report.json"
            reruns = []

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True, timeout=None):
                log_dir = Path(env[sweep.LOG_ENV])
                # Unit tests emit unattributed hit records (no scenario field).
                (log_dir / "unit.jsonl").write_text(
                    json.dumps({
                        "operation": "store_results",
                        "phase": "store.query",
                        "occurrence": 1,
                        "delay_ms": int(env[sweep.DELAY_MS_ENV]),
                        "armed_at_ms": 1,
                        "outcome": "completed",
                    }) + "\n",
                    encoding="utf-8",
                )
                self.assertNotIn("IPTV_TEST_BOUNDARY_DELAY_SCENARIO", env)
                self.assertNotIn("IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE", env)
                self.assertIsNotNone(timeout)

                if "--exact" in cmd:
                    name = cmd[cmd.index("--") + 1]
                    reruns.append((name, int(env[sweep.DELAY_MS_ENV])))
                    if name == "stores::fakes::transient_case":
                        return subprocess.CompletedProcess(
                            cmd, 0, stdout=f"test {name} ... ok\n", stderr=""
                        )
                    return subprocess.CompletedProcess(
                        cmd, 101, stdout=f"test {name} ... FAILED\n", stderr=""
                    )

                return subprocess.CompletedProcess(
                    cmd,
                    101,
                    stdout=(
                        "test stores::fakes::passing_case ... ok\n"
                        "test stores::fakes::known_case ... FAILED\n"
                        "test stores::fakes::new_fail_case ... FAILED\n"
                        "test stores::fakes::transient_case ... FAILED\n"
                    ),
                    stderr="",
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--target-kind", "lib",
                    "--operation", "store_results",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            # Fails at 250 ms for the unlisted unit test that still failed solo.
            self.assertEqual(rc, 1)
            self.assertEqual(
                reruns,
                [
                    ("stores::fakes::known_case", 250),
                    ("stores::fakes::new_fail_case", 250),
                    ("stores::fakes::transient_case", 250),
                ],
            )
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(
                [item["scenario"] for item in report["new_failures_at_60ms"]],
                ["lib::stores::fakes::new_fail_case"],
            )
            self.assertEqual(
                [item["scenario"] for item in report["known_failures_at_60ms"]],
                ["lib::stores::fakes::known_case"],
            )
            self.assertEqual(report["high_delay_only_failures"], [])

    def test_parse_cargo_test_output_survives_leaked_child_test_result_line(self):
        stdout = (
            "running 2 tests\n"
            "test a::first ... ok\n"
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 459 filtered out; finished in 0.00s\n"
            "test b::second ... FAILED\n"
            "\n"
            "failures:\n"
            "---- b::second stdout ----\n"
            "test nested::replayed ... FAILED\n"
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"
        )
        self.assertEqual(
            sweep.parse_cargo_test_output(stdout),
            [("a::first", "ok"), ("b::second", "FAILED")],
        )

    def test_lib_timeout_fails_target_and_saves_logs(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text("", encoding="utf-8")
            json_out = tmp_path / "report.json"

            def fake_timeout(cmd, cwd=None, env=None, capture_output=True, text=True, timeout=None):
                raise subprocess.TimeoutExpired(
                    cmd=cmd,
                    timeout=timeout or 1,
                    output="test stores::fakes::ok_one ... ok\n",
                    stderr="hanging test\n",
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_timeout),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--target-kind", "lib",
                    "--operation", "store_results",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            self.assertEqual(rc, 1)
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertTrue(report["targets"][0]["timed_out"])
            self.assertIn("timed out", report["targets"][0]["label"])
            self.assertEqual(len(report["new_failures_at_60ms"]), 1)
            self.assertTrue(report["new_failures_at_60ms"][0]["timed_out"])

    def test_lib_timeout_after_earlier_failure_still_fails_nightly(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text(
                "store_results lib::stores::fakes::known_case #727\n",
                encoding="utf-8",
            )
            json_out = tmp_path / "report.json"

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True, timeout=None):
                if "--exact" in cmd:
                    return subprocess.CompletedProcess(
                        cmd, 101, stdout="test stores::fakes::known_case ... FAILED\n", stderr=""
                    )
                raise subprocess.TimeoutExpired(
                    cmd=cmd,
                    timeout=timeout or 1,
                    output="test stores::fakes::known_case ... FAILED\n",
                    stderr="later test hung\n",
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--target-kind", "lib",
                    "--operation", "store_results",
                    "--delay-ms", "250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--json-out", str(json_out),
                    "--skip-build",
                ])

            self.assertEqual(rc, 1)
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertTrue(
                any(item.get("timed_out") for item in report["new_failures_at_60ms"])
            )

    def test_lib_multi_delay_reruns_each_delay_independently(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            known_file = tmp_path / "known.txt"
            known_file.write_text("", encoding="utf-8")
            reruns = []

            def fake_run(cmd, cwd=None, env=None, capture_output=True, text=True, timeout=None):
                delay = int(env[sweep.DELAY_MS_ENV])
                if "--exact" in cmd:
                    name = cmd[cmd.index("--") + 1]
                    reruns.append((name, delay))
                    if delay == 60:
                        return subprocess.CompletedProcess(
                            cmd, 0, stdout=f"test {name} ... ok\n", stderr=""
                        )
                    return subprocess.CompletedProcess(
                        cmd, 101, stdout=f"test {name} ... FAILED\n", stderr=""
                    )
                return subprocess.CompletedProcess(
                    cmd, 101, stdout="test stores::fakes::slow_race ... FAILED\n", stderr=""
                )

            with (
                patch.object(sweep.subprocess, "run", side_effect=fake_run),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                rc = sweep.main([
                    "--mode", "nightly",
                    "--target-kind", "lib",
                    "--operation", "store_results",
                    "--delay-ms", "60,250",
                    "--known-failures", str(known_file),
                    "--log-dir", str(tmp_path / "logs"),
                    "--skip-build",
                ])

            self.assertEqual(rc, 1)
            self.assertEqual(
                reruns,
                [("stores::fakes::slow_race", 60), ("stores::fakes::slow_race", 250)],
            )

    def test_lib_filter_routes_under_auto_target_kind(self):
        targets = sweep.build_targets(
            mode="nightly",
            delays_ms=[250],
            operations=("cast",),
            filter_expr="lib::stores::fakes::example",
            target_kind="auto",
        )
        self.assertEqual(len(targets), 1)
        self.assertEqual(targets[0].kind, "lib")
        self.assertEqual(targets[0].filter_expr, "stores::fakes::example")


if __name__ == "__main__":
    unittest.main()
