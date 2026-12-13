#!/usr/bin/env python3
"""Changelog, explicit preview policy and candidate-bound provenance contracts."""
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile


def module(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), Path(__file__).with_name(name + ".py"))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


class Contract(unittest.TestCase):
    def test_build_inventory_records_fixed_inputs_without_environment(self):
        inventory = module("build-inventory")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ("Cargo.lock", "rust-toolchain.toml", "nsh.rev", "tools/ci/package.Cargo.lock"):
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("synthetic pinned input")
            runner = Mock(return_value="synthetic version\n")
            result = inventory.inventory(root, runner, lambda name: name if name == "cargo" else None)
            self.assertEqual(len(result["files"]), 4)
            self.assertEqual(result["tools"], {"cargo": "synthetic version"})
            self.assertNotIn("environment", result)
            self.assertEqual(runner.call_count, 2)

    def test_android_distribution_upgrade_numbers_are_stable_and_bounded(self):
        version = module('version')
        self.assertEqual(version.android_version_code('0.1.5'), 10_100_599)
        self.assertEqual(version.android_version_code('0.3.0-beta.1'), 10_300_001)
        self.assertEqual(version.android_version_code('0.3.0-beta.2'), 10_300_002)
        self.assertEqual(version.android_version_code('0.3.0'), 10_300_099)
        values = ['0.1.5', '0.1.6-beta.1', '0.1.6', '0.2.0-beta.1', '0.2.0-beta.2', '0.2.0', '0.99.999', '1.0.0-beta.1', '1.0.0']
        codes = [version.android_version_code(value) for value in values]
        self.assertEqual(codes, sorted(set(codes)))
        for value in (
            '0.1.5-beta', '0.1.5-beta.0', '0.1.5-beta.01', '0.1.5-beta.99',
            '0.1.5-alpha.1', '01.2.3', '1.100.0', '0.1.1000', '209.0.0-beta.1', '210.0.0',
        ):
            with self.subTest(value=value), self.assertRaises(ValueError):
                version.android_version_code(value)

    def test_gradle_derives_the_same_android_version_code_and_never_a_run_number(self):
        # One rule for the APK and the AAB, in CI and by hand: a rerun or a
        # local build must never produce a lower code (#511), or every later
        # in-app update stalls.
        root = Path(__file__).resolve().parents[2]
        gradle = (root / "hosts/android/app/build.gradle.kts").read_text()
        self.assertNotIn("GITHUB_RUN_NUMBER", gradle)
        self.assertIn("versionCode = appVersionCode", gradle)
        formula = re.search(r"val code = ([0-9_ +*a-z]+)\n", gradle).group(1)
        bounds = re.search(
            r"require\((minor <= 99 && patch <= 999 && \(beta == null \|\| beta <= 98\) && code <= [0-9_]+)\)",
            gradle,
        ).group(1)

        version = module("version")

        def gradle_code(value):
            major, minor, patch, beta = version.parse_version(value)
            stage = 99 if beta is None else beta
            names = {"major": major, "minor": minor, "patch": patch, "beta": beta, "stage": stage}
            code = eval(formula.replace("_", ""), {}, names)  # noqa: S307 - the repository's own formula
            names["code"] = code
            py_bounds = bounds.replace("&&", "and").replace("||", "or").replace("== null", "is None").replace("_", "")
            if not eval(py_bounds, {}, names):  # noqa: S307
                raise ValueError(value)
            return code

        for value in (
            "0.0.0", "0.1.5", "0.1.14", "0.2.0", "0.3.0-beta.1", "0.3.0-beta.98",
            "0.3.0", "0.99.999", "1.0.0", "7.12.345", "208.99.999",
        ):
            with self.subTest(value=value):
                self.assertEqual(gradle_code(value), version.android_version_code(value))
        for value in ("0.100.0", "0.1.1000", "0.1.0-beta.99", "210.0.0"):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    version.android_version_code(value)
                with self.assertRaises(ValueError):
                    gradle_code(value)
        prepare = (root / "tools/ci/prepare-android.sh").read_text()
        self.assertIn(': "${IPTV_ANDROID_VERSION_CODE:?}"', prepare)
        self.assertLess(prepare.index("IPTV_ANDROID_VERSION_CODE"), prepare.index("assembleDirectRelease bundleRelease"))

    def test_linux_packaging_maps_beta_versions_below_stable_for_each_package_manager(self):
        root = Path(__file__).resolve().parents[2]
        script = (root / "tools/ci/package-linux.sh").read_text()
        self.assertIn('pkg_version="${VERSION/-beta./~beta.}"', script)
        self.assertIn('pkg_version="${VERSION/-beta./beta}"', script)
        self.assertIn('-v "$pkg_version"', script)
        self.assertIn('-p "$out/Patina-$VERSION-linux-x86_64.$extension"', script)

    def test_windows_packaging_accepts_beta_versions(self):
        root = Path(__file__).resolve().parents[2]
        script = (root / "tools/package-windows.ps1").read_text()
        match = re.search(r"-notmatch '([^']+)'", script)
        self.assertIsNotNone(match)
        pattern = re.compile(match.group(1))
        for valid in ("0.2.2", "0.2.3-beta.1", "1.0.0-beta.98"):
            self.assertIsNotNone(pattern.fullmatch(valid), valid)
        for invalid in ("0.2.3-beta.0", "0.2.3-alpha.1", "01.2.3"):
            self.assertIsNone(pattern.fullmatch(invalid), invalid)

    def test_tizen_widget_version_is_numeric_and_orders_beta_below_stable(self):
        version = module("version")
        self.assertEqual(version.tizen_widget_version("0.2.3-beta.1"), "0.2.301")
        self.assertEqual(version.tizen_widget_version("0.2.3-beta.2"), "0.2.302")
        self.assertEqual(version.tizen_widget_version("0.2.3"), "0.2.399")
        self.assertEqual(version.tizen_widget_version("0.3.0-beta.1"), "0.3.1")
        self.assertEqual(version.tizen_widget_version("0.3.0"), "0.3.99")
        root = Path(__file__).resolve().parents[2]
        for rel in ("hosts/tizen-nsh/build.sh", "hosts/tizen/build.sh"):
            self.assertIn("tizen_widget_version", (root / rel).read_text())

    def test_changelog_requires_exact_version_and_real_release_notes(self):
        plan = module("release-plan")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.7"\n')
            page = root / "CHANGELOG.md"
            for text in ("## [Unreleased]\n- Synthetic.\n", "## [9.8.70]\n- Synthetic.\n",
                         "## [9.8.7]\n### Fixed\n\n## [9.8.6]\n- Earlier.\n"):
                page.write_text(text)
                with self.assertRaises(ValueError):
                    plan.check_changelog(root, "refs/tags/v9.8.7")
            page.write_text("## [9.8.7] - 2026-01-01\n\n- Synthetic release.\n")
            plan.check_changelog(root, "refs/tags/v9.8.7")
            with self.assertRaisesRegex(ValueError, "tag"):
                plan.check_changelog(root, "refs/tags/v9.8.8")

    def test_a_beta_needs_its_own_section_and_unreleased_never_stands_in(self):
        plan = module("release-plan")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.7-beta.2"\n')
            page = root / "CHANGELOG.md"
            for text in ("## [Unreleased]\n\n- Synthetic.\n\n## [9.8.6] - 2026-01-01\n\n- Earlier.\n",
                         "## [9.8.7-beta.1] - 2026-01-01\n\n- Synthetic.\n",
                         "## [9.8.7]\n\n- Synthetic.\n",
                         "## [9.8.7-beta.2] - 2026-01-02\n\n<!-- skipped:\n#4 tests only\n-->\n"):
                page.write_text(text)
                with self.subTest(text=text), self.assertRaisesRegex(ValueError, r"\[9\.8\.7-beta\.2\]"):
                    plan.check_changelog(root, "refs/tags/v9.8.7-beta.2")
            page.write_text("## [9.8.7-beta.2] - 2026-01-02\n\n### Fixed\n\n- Synthetic fix. <!-- #5 -->\n\n"
                            "<!-- skipped:\n#4 tests only\n-->\n\n## [9.8.7-beta.1] - 2026-01-01\n\n- Earlier.\n")
            plan.check_changelog(root, "refs/tags/v9.8.7-beta.2")
            plan.check_changelog(root, "refs/heads/master")

    def test_the_release_section_is_read_around_html_comments(self):
        plan = module("release-plan")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.7"\n')
            page = root / "CHANGELOG.md"
            # A heading or bullet inside a comment is not real: the section
            # goes on past it, and a commented-out bullet is no entry.
            page.write_text("## [9.8.7]\n\n<!-- skipped:\n#4 tests only\n-->\n<!--\n## [9.8.6]\n-->\n\n"
                            "* Synthetic fix. <!-- #5 -->\n")
            plan.check_changelog(root, "refs/tags/v9.8.7")
            for text in ("## [9.8.7]\n\n<!--\n- Commented out.\n-->\n",
                         "## [9.8.7]\n\n- <!-- #5 -->\n",
                         "## [9.8.7]\n\n- One.\n\n## [9.8.7]\n\n- Two.\n",
                         # A comment opened on the heading line hides the bullet under it.
                         "## [9.8.7] <!-- draft\n- Hidden.\n-->\n",
                         # So does a fenced code block.
                         "## [9.8.7]\n\n```md\n- Example.\n```\n"):
                page.write_text(text)
                with self.subTest(text=text), self.assertRaisesRegex(ValueError, r"\[9\.8\.7\]"):
                    plan.check_changelog(root, "refs/tags/v9.8.7")

    def test_manual_promotion_requires_both_inputs_on_master_without_rehearsal(self):
        plan = module("release-plan")
        valid = ("workflow_dispatch", "refs/heads/master", "android-desktop", "false", "v9.8.7", "17")
        plan.check_promotion(*valid)
        for index, invalid in ((0, "push"), (1, "refs/heads/topic"), (2, "all"), (3, "true"),
                               (4, ""), (4, "../v9.8.7"), (5, ""), (5, "17/attempts/1")):
            with self.subTest(index=index, invalid=invalid), self.assertRaises(ValueError):
                arguments = list(valid)
                arguments[index] = invalid
                plan.check_promotion(*arguments)

    def test_publish_approval_requires_manual_promotion_without_rehearsal(self):
        plan = module("release-plan")
        plan.check_publish_approval("workflow_dispatch", "false", "v9.8.7", "17", "true")
        plan.check_publish_approval("push", "false", "", "", "false")
        plan.check_publish_approval("workflow_dispatch", "true", "", "", "false")
        for args in (
            ("push", "false", "v9.8.7", "17", "true"),
            ("workflow_dispatch", "true", "v9.8.7", "17", "true"),
            ("workflow_dispatch", "true", "", "", "true"),
            ("workflow_dispatch", "false", "", "", "true"),
            ("workflow_dispatch", "false", "v9.8.7", "", "true"),
            ("workflow_dispatch", "false", "", "17", "true"),
            ("workflow_dispatch", "false", "v9.8.7", "17", "yes"),
            ("workflow_dispatch", "false", "v9.8.7", "17", ""),
        ):
            with self.subTest(args=args), self.assertRaises(ValueError):
                plan.check_publish_approval(*args)

    def test_manual_promotion_accepts_versioned_notes_added_on_master_after_tagging(self):
        candidate = module("release-candidate")
        with tempfile.TemporaryDirectory() as temporary:
            tagged = Path(temporary) / "tagged"
            publisher = Path(temporary) / "publisher"
            for checkout in (tagged, publisher):
                checkout.mkdir()
                (checkout / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.7"\n')
                (checkout / "CHANGELOG.md").write_text("## [Unreleased]\n- Synthetic release.\n")
            with self.assertRaisesRegex(ValueError, "nonempty"):
                candidate.check_promotion_changelog(tagged, publisher, "v9.8.7", "9.8.7")
            (publisher / "CHANGELOG.md").write_text("## [9.8.7]\n- Synthetic release.\n")
            candidate.check_promotion_changelog(tagged, publisher, "v9.8.7", "9.8.7")
            (tagged / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.6"\n')
            with self.assertRaisesRegex(ValueError, "tag must match"):
                candidate.check_promotion_changelog(tagged, publisher, "v9.8.7", "9.8.6")

    def test_explicit_signing_mode_cannot_silently_downgrade_or_accept_partial_secrets(self):
        signing = module("signing-config")
        self.assertTrue(signing.validate("signed", [True] * 6))
        self.assertFalse(signing.validate("preview", [False] * 6))
        for mode, values in (("signed", [False] * 6), ("preview", [True] * 6),
                             ("signed", [True] * 5 + [False]), ("preview", [False] * 5 + [True]),
                             ("automatic", [False] * 6)):
            with self.assertRaises(ValueError):
                signing.validate(mode, values)

    def test_every_final_file_requires_build_predicate_workflow_commit_and_ref(self):
        provenance = module("build-provenance")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Synthetic.apk").write_bytes(b"generated")
            (root / "SHA256SUMS").write_bytes(b"generated checksum")
            runner = Mock()
            provenance.verify(root, "synthetic/repo", "a" * 40, "refs/tags/v9.8.7", runner)
            self.assertEqual(runner.call_count, 2)
            for call in runner.call_args_list:
                args = call.args[0]
                self.assertEqual(args[args.index("--predicate-type") + 1], "https://slsa.dev/provenance/v1")
                self.assertIn("synthetic/repo/.github/workflows/release.yml", args)
                self.assertIn("a" * 40, args)
                self.assertIn("refs/tags/v9.8.7", args)
            runner = Mock(side_effect=subprocess.CalledProcessError(1, ["gh", "attestation", "verify"]))
            with self.assertRaises(subprocess.CalledProcessError):
                provenance.verify(root, "synthetic/repo", "a" * 40, "refs/tags/v9.8.7", runner)
            for repo, sha, ref in ((None, "a" * 40, "refs/tags/v1"), ("synthetic/repo", "", "refs/tags/v1"),
                                   ("synthetic/repo", "a" * 40, "v1")):
                with self.assertRaises(ValueError):
                    provenance.verify(root, repo, sha, ref)


class Candidate(unittest.TestCase):
    def setUp(self):
        self.json = json
        self.candidate = module("release-candidate")
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.directory = self.root / "artifacts"
        self.directory.mkdir()
        for name in self.candidate.INPUTS:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("synthetic pinned input")
        (self.root / 'Cargo.toml').write_text('[workspace.package]\nversion="9.8.7"\n')
        (self.root / 'fuzz').mkdir()
        (self.root / 'fuzz/Cargo.toml').write_text('[[bin]]\nname="synthetic"\n')
        for name in self.candidate.REQUIRED:
            path = self.directory / name / "synthetic.bin"
            path.parent.mkdir()
            path.write_bytes(b"synthetic unsigned package")
        self.environment = {'GITHUB_EVENT_NAME': 'push', 'GITHUB_REF': 'refs/heads/master',
                            'GITHUB_REPOSITORY': 'synthetic/repo', 'GITHUB_SHA': 'a' * 40,
                            'GITHUB_RUN_ID': '17', 'GITHUB_RUN_ATTEMPT': '2',
                            'PLAN': json.dumps(self.candidate.validation.select([], 'release', self.root, candidate_build=True)),
                            'NEEDS': json.dumps({job: {'result': 'success'} for job in ('plan', 'validation', 'candidate')})}
        self.run = {'event': 'push', 'head_branch': 'master', 'head_sha': 'a' * 40,
                    'status': 'completed', 'conclusion': 'success', 'path': '.github/workflows/validation.yml',
                    'head_repository': {'full_name': 'synthetic/repo'}, 'id': 17, 'run_attempt': 2}
        self.candidate.seal(self.directory, self.environment, self.root)

    def verify(self):
        return self.candidate.verify(self.directory, self.run, 'synthetic/repo', 'a' * 40, self.root)

    def test_only_complete_exact_candidate_is_promoted(self):
        result = self.verify()
        self.assertEqual(len(result['files']), len(self.candidate.REQUIRED))
        self.assertEqual(result['build']['version'], '9.8.7')
        for key, value in (('event', 'pull_request'), ('head_branch', 'synthetic'), ('head_sha', 'b' * 40),
                           ('conclusion', 'failure'), ('status', 'in_progress'), ('path', '.github/workflows/ci.yml'),
                           ('head_repository', {'full_name': 'synthetic/fork'}), ('id', 18), ('run_attempt', 3)):
            with self.subTest(key=key):
                old = self.run[key]
                self.run[key] = value
                with self.assertRaises(ValueError):
                    self.verify()
                self.run[key] = old

    def test_changed_inputs_artifact_bytes_and_extra_files_fail_closed(self):
        for name in self.candidate.INPUTS:
            path = self.root / name
            content = path.read_bytes()
            path.write_bytes(b'changed pin')
            with self.assertRaisesRegex(ValueError, 'identity'):
                self.verify()
            path.write_bytes(content)
        path = next(self.directory.rglob('synthetic.bin'))
        content = path.read_bytes()
        path.write_bytes(b'changed package')
        with self.assertRaisesRegex(ValueError, 'bytes'):
            self.verify()
        path.write_bytes(content)
        extra = path.with_name('extra.bin')
        extra.write_bytes(b'not in manifest')
        with self.assertRaisesRegex(ValueError, 'bytes'):
            self.verify()
        extra.unlink()
        path.unlink()
        with self.assertRaisesRegex(ValueError, 'empty'):
            self.verify()

    def test_manifest_check_and_artifact_membership_cannot_be_weakened(self):
        manifest_path = self.directory / 'manifest.json'
        manifest = self.json.loads(manifest_path.read_text())
        for field, value in (('plan', {}), ('checks', {'validation': 'success'}),
                             ('build', {**manifest['build'], 'credentials': True}),
                             ('sha', 'b' * 40), ('run_id', 18), ('attempt', 1)):
            with self.subTest(field=field):
                manifest_path.write_text(self.json.dumps({**manifest, field: value}))
                with self.assertRaisesRegex(ValueError, 'identity'):
                    self.verify()
        manifest_path.write_text(self.json.dumps(manifest))
        extra = self.directory / 'packages-unexpected'
        extra.mkdir()
        (extra / 'synthetic.bin').write_bytes(b'extra group')
        with self.assertRaisesRegex(ValueError, 'groups'):
            self.verify()

    def test_pr_and_partial_or_failed_checks_cannot_seal(self):
        for key, value in (('GITHUB_EVENT_NAME', 'pull_request'), ('GITHUB_REF', 'refs/heads/synthetic'),
                           ('PLAN', '{}'), ('NEEDS', '{}'),
                           ('NEEDS', self.json.dumps({'plan': {'result': 'success'}, 'validation': {'result': 'success'},
                                                     'candidate': {'result': 'skipped'}}))):
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.candidate.seal(self.directory, {**self.environment, key: value}, self.root)

    def test_absent_expired_and_untrusted_runs_fall_back_but_bad_manifest_fails(self):
        environment = {'CANDIDATE_REUSE': 'true', 'GH_REPO': 'synthetic/repo', 'GITHUB_SHA': 'a' * 40}
        for runs, artifacts in (([], []), ([{**self.run, 'event': 'pull_request'}], []),
                                ([self.run], [{'name': 'release-candidate', 'expired': True}])):
            with patch.object(self.candidate, 'api', side_effect=lambda path: {'workflow_runs': runs} if '/workflows/' in path else {'artifacts': artifacts}), \
                    patch.object(self.candidate.subprocess, 'run') as runner:
                self.assertEqual(self.candidate.select(self.directory, environment), '')
                runner.assert_not_called()
        with patch.object(self.candidate, 'api', side_effect=[{'workflow_runs': [self.run]},
                {'artifacts': [{'name': 'release-candidate', 'expired': False}]}]), \
                patch.object(self.candidate.subprocess, 'run'), patch.object(self.candidate, 'verify', side_effect=ValueError('bad manifest')):
            with self.assertRaisesRegex(ValueError, 'bad manifest'):
                self.candidate.select(self.directory, environment)

    def master_lane_jobs(self):
        """The release tier's reusable lanes as a master run without reuse reports them."""
        validation = self.candidate.validation
        names = ("host / host-tests (ubuntu-24.04, app)", "coverage / coverage", "stress / memory", "smoke / build",
                 "smoke / streams", "smoke / smoke (tablet, google_apis, pixel_tablet)",
                 "smoke / smoke (tv, android-tv, tv_1080p)")
        return [*({"name": name, "conclusion": "success"} for name in names),
                {"name": validation.LINUX_CORE_JOB, "conclusion": "success",
                 "steps": [{"name": validation.CREDENTIALS_ON_HOST_STEP, "conclusion": "success"}]}]

    def test_promotion_reads_only_successful_exact_master_builds_and_their_artifacts(self):
        self.run["run_attempt"] = 3
        jobs = {"jobs": [{"name": name, "conclusion": "success"} for name in self.candidate.PROMOTION_JOBS]
                + self.master_lane_jobs()}
        artifacts = [{"name": name, "id": index, "expired": False, "digest": "sha256:" + "b" * 64,
                      "workflow_run": {"id": self.run["id"], "head_sha": self.run["head_sha"]}}
                     for index, name in enumerate(sorted(self.candidate.REQUIRED), 1)]
        repository, commit = self.run["head_repository"]["full_name"], self.run["head_sha"]

        def inspect(run, jobs, artifacts):
            with patch.object(self.candidate, "api", side_effect=[
                run, jobs, {"artifacts": artifacts, "total_count": len(artifacts)},
            ]) as api:
                result = self.candidate.promotion_inputs(repository, str(self.run["id"]), commit)
                self.assertIn("/attempts/3/jobs?", api.call_args_list[1].args[0])
                return result

        attempt, checks, inventory, reuse = inspect(self.run, jobs, artifacts)
        self.assertEqual(attempt, 3)
        self.assertIsNone(reuse)
        self.assertEqual(checks, dict.fromkeys(self.candidate.PROMOTION_JOBS, "success"))
        self.assertEqual(set(inventory), self.candidate.REQUIRED)
        split = (self.candidate.PROMOTION_JOBS - {self.candidate.LEGACY_ANDROID_JOB}) | self.candidate.SPLIT_ANDROID_JOBS
        split_jobs = {"jobs": [{"name": name, "conclusion": "success"} for name in sorted(split)]
                      + self.master_lane_jobs()}
        self.assertEqual(inspect(self.run, split_jobs, artifacts)[1], dict.fromkeys(split, "success"))
        split_jobs['jobs'] = [job for job in split_jobs['jobs'] if job['name'] != 'candidate / android-package']
        with self.assertRaisesRegex(ValueError, 'every unsigned package build'):
            inspect(self.run, split_jobs, artifacts)
        for run, job_result, artifact_result in (
            ({**self.run, "head_sha": "c" * 40}, jobs, artifacts),
            ({**self.run, "event": "pull_request"}, jobs, artifacts),
            ({**self.run, "conclusion": "failure"}, jobs, artifacts),
            (self.run, {"jobs": jobs["jobs"][1:]}, artifacts),
            (self.run, {"jobs": [{**jobs["jobs"][0], "conclusion": "skipped"}, *jobs["jobs"][1:]]}, artifacts),
            (self.run, jobs, artifacts[1:]),
            (self.run, jobs, [*artifacts, artifacts[0]]),
            (self.run, jobs, [{**artifacts[0], "digest": None}, *artifacts[1:]]),
            (self.run, jobs, [{**artifacts[0], "expired": True}, *artifacts[1:]]),
            (self.run, jobs, [{**artifacts[0], "workflow_run": {"id": 99, "head_sha": commit}}, *artifacts[1:]]),
        ):
            with self.assertRaises(ValueError):
                inspect(run, job_result, artifact_result)

    def reuse_fixture(self):
        fixtures = module("test-validation-plan")
        github = fixtures.FakeGitHub(master_sha='a' * 40)
        github.runs = [fixtures.pr_run(head_commit={'id': fixtures.HEAD_SHA, 'tree_id': fixtures.TREE})]
        reuse = self.candidate.validation.find_reuse('a' * 40, 'synthetic/repo', github)
        self.assertEqual(reuse['lanes'], ['host-linux', 'coverage', 'smoke'])
        plan = self.candidate.validation.select([], 'release', self.root, candidate_build=True, reuse=reuse)
        return fixtures, github, reuse, plan

    def test_seal_records_reused_pr_lanes_only_after_requalifying_the_run(self):
        fixtures, github, reuse, plan = self.reuse_fixture()
        environment = {**self.environment, 'PLAN': json.dumps(plan)}
        manifest = self.candidate.seal(self.directory, environment, self.root, github)
        self.assertEqual(manifest['plan']['reused'], reuse)
        # Artifacts stay bound to this SHA and run; only test lanes came from the PR run.
        self.assertEqual((manifest['sha'], manifest['run_id']), ('a' * 40, 17))
        self.assertEqual(set(manifest['files']), set(self.candidate.inventory(self.directory)))
        self.assertEqual(self.candidate.verify(self.directory, self.run, 'synthetic/repo', 'a' * 40, self.root, github),
                         manifest)
        # The same record fails once GitHub no longer shows a qualifying run.
        github.attempts[900, 1] = fixtures.pr_run(head_repository={'full_name': 'example/fork'})
        with self.assertRaisesRegex(ValueError, 'no longer qualifies'):
            self.candidate.verify(self.directory, self.run, 'synthetic/repo', 'a' * 40, self.root, github)
        with self.assertRaisesRegex(ValueError, 'no longer qualifies'):
            self.candidate.seal(self.directory, environment, self.root, github)
        # A widened claim cannot be sealed: the PR run never passed stress.
        widened = {**plan, 'reused': {**reuse, 'lanes': ['host-linux', 'coverage', 'smoke', 'stress']}, 'stress': False}
        github = self.reuse_fixture()[1]
        with self.assertRaises(ValueError):
            self.candidate.seal(self.directory, {**environment, 'PLAN': json.dumps(widened)}, self.root, github)
        # Lanes skipped without any reuse record never seal.
        skipped = {**self.candidate.validation.select([], 'release', self.root, candidate_build=True), 'coverage': False}
        with self.assertRaisesRegex(ValueError, 'must pass before sealing'):
            self.candidate.seal(self.directory, {**environment, 'PLAN': json.dumps(skipped)}, self.root, github)

    def test_promotion_requalifies_lanes_the_master_run_skipped(self):
        fixtures, github, reuse, _ = self.reuse_fixture()
        validation = self.candidate.validation
        jobs = [job for job in self.master_lane_jobs()
                if not job['name'].startswith(('host / host-tests (ubuntu', 'coverage /', 'smoke /'))]
        jobs.append({'name': 'credentials / isolated-broker', 'conclusion': 'success'})
        self.assertEqual(self.candidate.promotion_reuse('synthetic/repo', 'a' * 40, jobs, github), reuse)
        for broken in ({'attempt': fixtures.pr_run(conclusion='failure')},
                       {'comparison': {'status': 'diverged', 'behind_by': 3}}):
            with self.subTest(broken=broken):
                github = fixtures.FakeGitHub(master_sha='a' * 40)
                if 'attempt' in broken:
                    github.attempts[900, 1] = broken['attempt']
                else:
                    github.comparison = broken['comparison']
                with self.assertRaisesRegex(ValueError, 'without a qualifying ready pull request run'):
                    self.candidate.promotion_reuse('synthetic/repo', 'a' * 40, jobs, github)
        # Stress was skipped on master too, but the PR run never ran it.
        github = fixtures.FakeGitHub(master_sha='a' * 40)
        partial = [job for job in jobs if job['name'] != 'stress / memory']
        with self.assertRaisesRegex(ValueError, 'skipped host-linux, coverage, smoke, stress'):
            self.candidate.promotion_reuse('synthetic/repo', 'a' * 40, partial, github)
        # A master run that ran every lane needs no PR evidence and makes no API call.
        github.fail = 'repos/'
        self.assertIsNone(self.candidate.promotion_reuse('synthetic/repo', 'a' * 40, self.master_lane_jobs(), github))
        self.assertEqual(validation.REUSABLE.keys(), {'host-linux', 'coverage', 'smoke', 'stress', 'credentials'})

    def test_seal_names_the_missing_android_artifact(self):
        android = self.directory / 'signing-input-android'
        (android / 'synthetic.bin').unlink()
        android.rmdir()
        with self.assertRaisesRegex(ValueError, 'missing candidate artifact groups: signing-input-android'):
            self.candidate.seal(self.directory, self.environment, self.root)

    def test_promotion_artifacts_cannot_write_outside_their_group_or_overwrite_members(self):
        group = self.root / "group"
        group.mkdir()
        archive = self.root / "artifact.zip"
        with zipfile.ZipFile(archive, "w") as output:
            output.writestr("synthetic.bin", b"generated bytes")
        self.candidate.unpack_zip(archive, group)
        self.assertEqual((group / "synthetic.bin").read_bytes(), b"generated bytes")
        with self.assertRaises(FileExistsError):
            self.candidate.unpack_zip(archive, group)
        for name in ("../outside", "/outside", "directory/member"):
            with self.subTest(name=name), zipfile.ZipFile(archive, "w") as output:
                output.writestr(name, b"generated bytes")
            with self.assertRaises(ValueError):
                self.candidate.unpack_zip(archive, group)

    def test_android_proguard_keeps_all_nsh_jni_symbols(self):
        repo = Path(__file__).resolve().parents[2]
        java_rs = repo.parent / "nsh-patina" / "crates" / "nsh-platform-android" / "src" / "java.rs"
        if not java_rs.is_file():
            self.skipTest("pinned ../nsh-patina checkout not present")
        source = java_rs.read_text(encoding="utf-8")
        proguard_raw = (repo / "hosts" / "android" / "app" / "proguard-rules.pro").read_text(encoding="utf-8")
        # Strip ProGuard comments so commented-out rules cannot satisfy the contract.
        proguard = "\n".join(line.split("#", 1)[0] for line in proguard_raw.splitlines())
        # Map every `let <var> = class(&mut env, "com/longbridge/nsh/<Class>")` and
        # `let <alias>: &JClass = <var>.as_obj().into()` in java::init to its dotted class name.
        classes = {}
        for var, path in re.findall(r'let\s+(\w+)\s*=\s*class\([^,]+,\s*"(com/longbridge/nsh/[^"]+)"\)', source):
            classes[var] = path.replace("/", ".")
        for alias, var in re.findall(r'let\s+(\w+)\s*:\s*&JClass[^=]*=\s*(\w+)\.as_obj\(\)\.into\(\)', source):
            if var in classes:
                classes[alias] = classes[var]
        self.assertTrue(classes, "expected NSH JNI class lookups in java.rs")
        all_classes = set(classes.values()) | {
            path.replace("/", ".")
            for path in re.findall(r'class\([^,]+,\s*"(com/longbridge/nsh/[^"]+)"\)', source)
        }
        # Every class looked up via env.find_class(...) requires `-keep` (not `-keepclassmembers`)
        # so R8 cannot rename or strip the class itself.
        keep_blocks = {}
        for name, body in re.findall(
            r'-keep(?:,[^\s]+)?\s+class\s+(com\.longbridge\.nsh\.\w+)\s*\{([^}]*)\}',
            proguard,
            re.DOTALL,
        ):
            keep_blocks[name] = keep_blocks.get(name, "") + "\n" + body
        for cls in sorted(all_classes):
            self.assertIn(cls, keep_blocks, f"missing -keep rule for JNI class {cls}")
        jni_primitives = {
            "Z": "boolean", "B": "byte", "C": "char", "S": "short",
            "I": "int", "J": "long", "F": "float", "D": "double", "V": "void",
        }
        def parse_jni_types(desc):
            types, i = [], 0
            while i < len(desc):
                dims = 0
                while desc[i] == "[":
                    dims += 1
                    i += 1
                if desc[i] == "L":
                    end = desc.index(";", i)
                    base = desc[i + 1:end].replace("/", ".")
                    i = end + 1
                else:
                    base = jni_primitives[desc[i]]
                    i += 1
                types.append(base + "[]" * dims)
            return types
        lookups = re.findall(
            r'get_(static_)?method_id\(\s*(\w+)\s*,\s*"([^"]+)"\s*,\s*"(\([^)]*\)[^"]+)"',
            source,
            re.DOTALL,
        )
        self.assertGreaterEqual(len(lookups), 30, "expected full set of NSH JNI method lookups in java.rs")
        for is_static, var, method, descriptor in lookups:
            cls = classes[var]
            body = keep_blocks[cls]
            if "<methods>" in body:
                continue
            params_desc, ret_desc = descriptor[1:].split(")", 1)
            expected_params = parse_jni_types(params_desc)
            expected_ret = parse_jni_types(ret_desc)[0]
            matches = re.findall(
                rf'(static\s+)?([^\s;]+)\s+{re.escape(method)}\s*\(([^)]*)\)\s*;',
                body,
            )
            self.assertTrue(matches, f"missing ProGuard keep rule for JNI method {cls}.{method} {descriptor}")
            ok = False
            for rule_static, rule_ret, rule_params in matches:
                if bool(is_static) != bool(rule_static):
                    continue
                if rule_ret not in ("***", expected_ret):
                    continue
                if rule_params.strip() == "...":
                    ok = True
                    break
                parsed_params = [p.strip() for p in rule_params.split(",") if p.strip()]
                if parsed_params == expected_params:
                    ok = True
                    break
            self.assertTrue(
                ok,
                f"ProGuard rule for {cls}.{method} does not match JNI descriptor {descriptor} (static={bool(is_static)})",
            )


if __name__ == "__main__":
    unittest.main()
