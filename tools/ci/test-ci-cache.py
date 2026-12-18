#!/usr/bin/env python3
"""Check finished-tool cache identities without installing or downloading tools."""
from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
ACTION = Path(".github/actions/cargo-tool/action.yml")
RECIPE = (ROOT / ACTION).read_text(encoding="utf-8")
IDENTITY = textwrap.dedent(RECIPE.split('python3 - <<\'PY\' >> "$GITHUB_OUTPUT"\n', 1)[1].split("        PY\n", 1)[0])


class ToolCache(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        previous = Path.cwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, previous)
        ACTION.parent.mkdir(parents=True)
        ACTION.write_text(RECIPE, encoding="utf-8")
        self.environment = {
            "RUNNER_TEMP": str(self.root / "runner"),
            "RUNNER_OS": "Windows" if os.name == "nt" else "Linux",
            "CARGO_HOME": str(self.root / "cargo"),
            "TOOL_NAME": "cargo-about",
            "TOOL_VERSION": "0.9.3",
            "TOOL_FEATURES": "cli",
            "TOOL_RECIPE_VERSION": "1",
        }

    def identity(self, compiler="generated compiler identity", **environment):
        output = io.StringIO()
        with patch.dict(os.environ, self.environment | environment, clear=True), redirect_stdout(output), \
                patch("subprocess.check_output", return_value=compiler):
            exec(compile(IDENTITY, str(ACTION), "exec"), {})
        return dict(line.split("=", 1) for line in output.getvalue().splitlines())

    def test_application_dependencies_and_sources_do_not_invalidate_finished_tools(self):
        before = self.identity()
        Path("Cargo.lock").write_text("generated dependency change\n")
        Path("app.rs").write_text("generated application change\n")
        self.assertEqual(self.identity(), before)
        executable = "cargo-about.exe" if os.name == "nt" else "cargo-about"
        self.assertEqual(Path(before["path"]), Path(before["root"]) / "bin" / executable)

    def test_tool_cache_targets_the_installed_executable_on_each_platform(self):
        for platform, executable in (("Windows", "cargo-about.exe"), ("Linux", "cargo-about"),
                                     ("macOS", "cargo-about")):
            with self.subTest(platform=platform):
                identity = self.identity(RUNNER_OS=platform)
                self.assertEqual(Path(identity["path"]), Path(identity["root"]) / "bin" / executable)

    def test_explicit_cargo_home_never_requires_a_system_home_directory(self):
        with patch.object(Path, "home", side_effect=RuntimeError("no system home")):
            self.assertEqual(Path(self.identity()["root"]),
                             Path(self.environment["RUNNER_TEMP"]) / "patina-cargo-tools/cargo-about")

    def test_tool_version_features_and_compiler_flags_are_distinct(self):
        before = self.identity()["key"]
        self.assertNotEqual(before, self.identity(compiler="different generated compiler")["key"])
        for environment in (
            {"TOOL_NAME": "cargo-deny"}, {"TOOL_VERSION": "0.9.4"},
            {"TOOL_FEATURES": ""}, {"RUSTFLAGS": "-C target-cpu=generated"},
        ):
            with self.subTest(environment=environment):
                self.assertNotEqual(before, self.identity(**environment)["key"])

    def test_recipe_version_and_global_config_invalidate_the_tool(self):
        before = self.identity(TOOL_RECIPE_VERSION="1")["key"]
        ACTION.write_text(RECIPE + "\n# generated recipe change\n", encoding="utf-8")
        self.assertEqual(before, self.identity(TOOL_RECIPE_VERSION="1")["key"])
        changed = self.identity(TOOL_RECIPE_VERSION="2")["key"]
        self.assertNotEqual(before, changed)
        config = Path(self.environment["CARGO_HOME"]) / "config.toml"
        config.parent.mkdir()
        config.write_text('[build]\nrustflags = ["--cfg=generated"]\n')
        configured = self.identity(TOOL_RECIPE_VERSION="2")["key"]
        self.assertNotEqual(changed, configured)
        Path('.cargo').mkdir()
        Path('.cargo/config.toml').write_text('[build]\nrustflags = ["--cfg=generated_workspace"]\n')
        self.assertNotEqual(configured, self.identity(TOOL_RECIPE_VERSION="2")["key"])

    def test_inherited_cargo_profile_flags_invalidate_a_source_build(self):
        before = self.identity()["key"]
        self.assertNotEqual(before, self.identity(CARGO_PROFILE_RELEASE_PANIC="abort")["key"])

    def test_windows_cargo_about_is_staged_by_the_existing_candidate_job(self):
        workflow = (ROOT / ".github/workflows/unsigned-candidate.yml").read_text()
        candidate = workflow.split("  windows-package:", 1)[1].split("  android-native:", 1)[0]
        self.assertIn("stage-release: 'true'", candidate)
        # The candidate builds shipped-notice tools from source, so staging
        # must not depend on the Actions cache it deliberately disables.
        self.assertIn("cache: 'false'", candidate)
        stage = next(step for step in steps(RECIPE) if "id: stage\n" in step)
        condition = next(line for line in stage.splitlines() if line.strip().startswith("if:"))
        self.assertIn("inputs.stage-release == 'true'", condition)
        self.assertNotIn("inputs.cache", condition)
        self.assertIn("steps.durable.outputs.restored != 'true'", condition)
        self.assertIn("github.workflow != 'Release'", condition)
        self.assertIn("github.event_name == 'push'", RECIPE)
        self.assertIn("github.ref == 'refs/heads/master'", RECIPE)
        retained = next(step for step in steps(RECIPE) if "name: patina-cargo-about-${{ runner.arch }}" in step)
        self.assertIn("retention-days: 30", retained)
        staged = next(step for step in steps(RECIPE) if "name: patina-cargo-about-release-" in step)
        self.assertEqual("overwrite: true", staged.splitlines()[-1].strip())

    def test_invalid_executable_names_are_rejected(self):
        with self.assertRaisesRegex(SystemExit, "invalid Cargo tool name"):
            self.identity(TOOL_NAME="../generated")

    def test_upstream_tool_verifies_checksum_before_extracting(self):
        spec = importlib.util.spec_from_file_location('upstream_tool', ROOT / 'tools/ci/restore-cargo-tool.py')
        upstream = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(upstream)
        name = 'cargo-synthetic'
        archive = io.BytesIO()
        content = b'synthetic executable'
        with tarfile.open(fileobj=archive, mode='w:gz') as bundle:
            member = tarfile.TarInfo(f'synthetic-release/{name}')
            member.size = len(content)
            bundle.addfile(member, io.BytesIO(content))
        data = archive.getvalue()
        pin = self.root / 'synthetic-pins.json'
        destination = self.root / 'bin' / name
        with patch.object(upstream, 'PINS', pin), patch.object(upstream, 'urlopen', side_effect=lambda *a, **k: io.BytesIO(data)):
            pin.write_text(json.dumps({'synthetic': {'url': 'https://example.test/tool', 'sha256': '0' * 64}}))
            with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                upstream.restore('synthetic', destination)
            self.assertFalse(destination.exists())
            pin.write_text(json.dumps({'synthetic': {'url': 'https://example.test/tool', 'sha256': hashlib.sha256(data).hexdigest()}}))
            self.assertTrue(upstream.restore('synthetic', destination))
        self.assertEqual(destination.read_bytes(), content)

    def test_restore_cargo_tool_cli_without_github_output(self):
        clean_env = {k: v for k, v in os.environ.items() if k != 'GITHUB_OUTPUT'}
        destination = self.root / 'bin/cargo-synthetic'
        cli_fail = subprocess.run(
            [sys.executable, str(ROOT / 'tools/ci/restore-cargo-tool.py'), 'missing:key', str(destination)],
            env=clean_env, capture_output=True, text=True,
        )
        self.assertNotEqual(cli_fail.returncode, 0)
        self.assertNotIn('KeyError', cli_fail.stderr)
        self.assertIn('Could not restore', cli_fail.stderr)

    def test_clean_shipping_builds_can_reuse_exact_tools_without_bulk_cargo_cache(self):
        setup = (ROOT / ".github/actions/setup/action.yml").read_text(encoding="utf-8")
        self.assertIn("cache: ${{ inputs.tool-cache }}", setup)
        self.assertIn("if: inputs.cache == 'true'", setup)
        self.assertIn("if: inputs.cache == 'true'", RECIPE)
        self.assertIn("github.ref == 'refs/heads/master'", RECIPE)
        self.assertIn("steps.tool.outputs.cache-hit != 'true'", RECIPE)

    @unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "macOS setup uses Bash")
    def test_mac_packages_use_preinstalled_pkg_config_and_host_tests_keep_ffmpeg(self):
        section = SETUP.split("    - name: Install system packages\n", 1)[1]
        script = textwrap.dedent(section.split("      run: |\n", 1)[1].split("    # Saved here", 1)[0])
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        for name, body in (("brew", 'printf "%s\\n" "$*"'), ("pkg-config", "exit 0")):
            stub = bin_dir / name
            stub.write_text(f"#!/bin/sh\n{body}\n")
            stub.chmod(0o755)
        bash = shutil.which("bash")
        for mode, expected in (("macos-package", ""), ("host", "install ffmpeg\n")):
            with self.subTest(mode=mode):
                output = subprocess.check_output(
                    [bash, "-euo", "pipefail", "-c", script], text=True,
                    env=os.environ | {"PATH": str(bin_dir), "RUNNER_OS": "macOS", "PREREQUISITES": mode},
                )
                self.assertEqual(output, expected)

    def test_windows_candidate_seeds_the_installer_cache_without_restoring(self):
        setup = (ROOT / ".github/actions/setup-windows/action.yml").read_text(encoding="utf-8")
        preview = (ROOT / ".github/workflows/windows-package-check.yml").read_text(encoding="utf-8")
        candidate = (ROOT / ".github/workflows/unsigned-candidate.yml").read_text(encoding="utf-8")
        windows = candidate.split("  windows-package:\n", 1)[1].split("  android-native:\n", 1)[0]
        self.assertIn("profile: installer", preview)
        self.assertIn("profile: installer", windows)
        self.assertIn("cache-lookup-only: 'true'", windows)
        self.assertIn("add-job-id-key: 'false'", setup)
        self.assertIn("key: windows-${{ inputs.profile }}-v1-${{ steps.compiler.outputs.key }}-", setup)
        self.assertIn("hashFiles('nsh.rev', 'tools/mpv-runtime/runtime.json')", setup)
        self.assertNotIn("shared-key:", setup)
        self.assertIn("lookup-only: ${{ inputs.cache-lookup-only }}", setup)
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/master' }}", setup)
        self.assertNotIn("'tools/ci/check-plan.py'", setup)
        self.assertNotIn("'tools/build-windows.ps1'", setup)

    def test_macos_preview_fallback_only_reads_compatible_dependencies(self):
        cache = (ROOT / ".github/actions/desktop-cargo-cache/action.yml").read_text(encoding="utf-8")
        exact, fallback = [step for step in steps(cache) if "uses:" in step]
        self.assertIn("id: exact", exact)
        self.assertIn("uses: Swatinem/rust-cache@", exact)
        self.assertIn("cache-bin: 'false'", exact)
        self.assertIn("uses: actions/cache/restore@", fallback)
        self.assertIn("github.event_name == 'pull_request' && inputs.platform == 'macos' &&", fallback)
        self.assertIn("inputs.lookup-only != 'true' && steps.exact.outputs.cache-hit == 'false'", fallback)
        paths = fallback.split("path: |")[1].split("key:")[0].strip().splitlines()
        self.assertEqual([path.strip() for path in paths], [
            "${{ env.CARGO_HOME }}/registry",
            "${{ env.CARGO_HOME }}/git",
            "${{ github.workspace }}/target/desktop-cargo",
        ])
        prefix = fallback.split("restore-keys: |")[1].strip()
        self.assertEqual(prefix, "v0-rust-desktop-package-macos-v3-${{ steps.compiler.outputs.key }}-")

    def test_packaging_cache_uses_the_generated_graph_on_previews_and_nightly(self):
        workflow = (ROOT / ".github/workflows/validation.yml").read_text(encoding="utf-8")
        self.assertIn("  schedule:", workflow)
        self.assertIn("uses: ./.github/workflows/package-check.yml", workflow)
        package = (ROOT / ".github/workflows/package-check.yml").read_text(encoding="utf-8")
        cache = (ROOT / ".github/actions/desktop-cargo-cache/action.yml").read_text(encoding="utf-8")
        candidate = (ROOT / ".github/workflows/unsigned-candidate.yml").read_text(encoding="utf-8")
        self.assertIn("uses: ./.github/actions/desktop-cargo-cache", package)
        self.assertIn("uses: ./.github/actions/desktop-cargo-cache", candidate)
        self.assertIn("workspaces: crates/iptv-app/.nsh/rust-describe -> ../../../../target/desktop-cargo", cache)
        self.assertIn("lookup-only: 'true'", candidate)
        self.assertEqual(package.count("CARGO_TARGET_DIR: ${{ github.workspace }}/target/desktop-cargo"), 2)
        self.assertEqual(candidate.count("CARGO_TARGET_DIR: ${{ github.workspace }}/target/desktop-cargo"), 2)
        self.assertIn("add-job-id-key: 'false'", cache)
        for workflow, condition in ((package, "if: matrix.platform == 'macos'"),
                                    (candidate, "if: matrix.platform == 'macos' && github.ref == 'refs/heads/master'")):
            cache_steps = [step for step in steps(workflow) if "uses: ./.github/actions/desktop-cargo-cache" in step]
            self.assertEqual(len(cache_steps), 1)
            self.assertIn(condition + "\n", cache_steps[0])
        self.assertIn("format('desktop-package-macos-v3-{0}-{1}', steps.compiler.outputs.key,", cache)
        self.assertIn("format('desktop-package-v2-linux-{0}-{1}', steps.compiler.outputs.key,", cache)
        self.assertIn("'tools/ci/package.Cargo.lock'", cache)
        self.assertNotIn("shared-key:", cache)
        self.assertIn("cargo-cache: 'false'", package)
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/master' }}", cache)
        spec = importlib.util.spec_from_file_location("validation", ROOT / "tools/ci/validation-plan.py")
        validation = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(validation)
        self.assertTrue(validation.select([], tier="full")["packages"])
        for path in ("tools/package-macos.sh", "nsh.rev", ".github/actions/setup/action.yml"):
            self.assertTrue(validation.select([path])["packages"], path)

    def test_validation_retains_successful_dependency_work_after_test_failure_only_on_master(self):
        for action, save in (("setup", "save-if: ${{ github.ref == 'refs/heads/master' && inputs.cargo-cache-save == 'true' }}"),
                             ("setup-windows", "save-if: ${{ github.ref == 'refs/heads/master' }}")):
            text = (ROOT / f".github/actions/{action}/action.yml").read_text()
            self.assertIn("cache-on-failure: ${{ inputs.cache-on-failure }}", text)
            self.assertIn(save, text)
            self.assertIn("if: inputs.cache == 'true'", text)
        host = (ROOT / ".github/workflows/ci.yml").read_text()
        # The Linux app part builds the wasm SQLite store and the app build, so it keeps a cache of its own.
        # Only a split macOS full tier's app part restores core's without saving (#336).
        self.assertIn("cache-key: ${{ matrix.part == 'app' && 'host-v2-app' || 'host-v2' }}", host)
        self.assertIn("cargo-cache-save: ${{ matrix.macos-part != 'app' }}", host)
        for workflow in ("ci", "windows", "coverage"):
            text = (ROOT / f".github/workflows/{workflow}.yml").read_text()
            self.assertIn("cache-on-failure: 'true'", text)

    def test_low_value_bulk_caches_are_off_and_the_fuzz_corpus_is_kept(self):
        for workflow in ("ios", "import-stress", "android"):
            text = (ROOT / f".github/workflows/{workflow}.yml").read_text()
            self.assertIn("cargo-cache: 'false'", text)
        fuzz = (ROOT / ".github/workflows/fuzz.yml").read_text()
        self.assertNotIn("Swatinem/rust-cache", fuzz)
        self.assertIn("restore-keys: fuzz-corpus-all-", fuzz)
        self.assertIn("name: cargo-fuzz", fuzz)

    @unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "composite installation uses Bash")
    def test_tool_install_uses_its_own_root_and_fixed_bootstrap_profile(self):
        install = re.search(r"(?ms)^      run: \|\n(        args=\(\).*?)(?=^    (?:- |#))", RECIPE)
        self.assertIsNotNone(install)
        binary = self.root / "bin"
        binary.mkdir()
        cargo = binary / "cargo"
        cargo.write_text(f"#!{sys.executable}\n" + '''import json, os, pathlib, sys
args = sys.argv[1:]
root = pathlib.Path(args[args.index("--root") + 1])
tool = root / "bin" / args[1]
tool.parent.mkdir(parents=True)
tool.write_text("generated executable")
tool.chmod(0o755)
pathlib.Path(os.environ["INSTALL_LOG"]).write_text(json.dumps({
    "args": args,
    "profile": [os.environ[k] for k in ("CARGO_PROFILE_RELEASE_LTO",
                "CARGO_PROFILE_RELEASE_OPT_LEVEL", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS")],
}))
''', encoding="utf-8")
        cargo.chmod(0o755)
        root = self.root / "finished tool"
        log = self.root / "install.json"
        environment = dict(os.environ, **self.environment, TOOL_ROOT=str(root), INSTALL_LOG=str(log),
                           CARGO_PROFILE_RELEASE_LTO="false", CARGO_PROFILE_RELEASE_OPT_LEVEL="1",
                           CARGO_PROFILE_RELEASE_CODEGEN_UNITS="16")
        environment["PATH"] = str(binary) + os.pathsep + os.defpath
        subprocess.run(["bash", "-euo", "pipefail", "-c", textwrap.dedent(install[1])],
                       env=environment, check=True)
        recorded = json.loads(log.read_text())
        self.assertEqual(recorded["args"], ["install", "cargo-about", "--version", "0.9.3",
                                            "--locked", "--root", str(root), "--features", "cli"])
        self.assertEqual(recorded["profile"], ["false", "1", "16"])
        self.assertTrue((root / "bin/cargo-about").is_file())


APT = ROOT / "tools/ci/apt-install.sh"
SETUP = (ROOT / ".github/actions/setup/action.yml").read_text(encoding="utf-8")
# Stand-ins for the root-only commands, so the script runs unprivileged.
FAKES = {
    "sudo": 'exec "$@"\n',
    "chown": "exit 0\n",
    "debconf-set-selections": 'cat >> "$FAKE_LOG.debconf"\n',
    # `timeout [--kill-after=30] SECONDS COMMAND...` records the bound it was given.
    "timeout": 'case "$1" in --*) shift ;; esac; echo "bound $1" >> "$FAKE_LOG"; shift; exec "$@"\n',
    "dpkg": 'if [ "$1" = --print-architecture ]; then echo "${FAKE_ARCH:-amd64}"; else echo "dpkg $*" >> "$FAKE_LOG"; fi\n',
    "apt-cache": textwrap.dedent("""\
        echo "apt-cache $*" >> "$FAKE_LOG"
        independent=false
        while [ "$1" = -o ]; do
          case "$2" in */patina-ubuntu.sources) independent=true ;; esac
          shift 2
        done
        shift # policy
        for package in "$@"; do
          if [ "$independent" = false ] || [ "${FAKE_FALLBACK_EMPTY:-}" = true ]; then
            [ "${FAKE_EMPTY:-}" != true ] || continue
            if [ "$package" = "${FAKE_MISSING:-}" ]; then
              printf '%s:\n  Installed: (none)\n  Candidate: (none)\n' "$package"
              continue
            fi
          fi
          printf '%s:\n  Installed: (none)\n  Candidate: 1.0\n' "$package"
        done
        """),
    "apt-get": textwrap.dedent("""\
        echo "apt-get $*" >> "$FAKE_LOG"
        count=$(grep -c '^apt-get' "$FAKE_LOG")
        for failing in ${FAKE_FAIL:-}; do
          if [ "$failing" = "$count" ]; then exit 100; fi
        done
        case "$*" in
          *patina-ubuntu.sources*) ;;
          *--download-only*) if [ "${FAKE_EMPTY:-}" = true ]; then exit 100; fi ;;
        esac
        """),
}


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "the Linux package install uses Bash")
class AptInstall(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        for name, body in FAKES.items():
            path = bin_dir / name
            path.write_text("#!/usr/bin/env bash\n" + body)
            path.chmod(0o755)
        self.log = self.root / "log"
        self.initramfs = self.root / "update-initramfs.conf"
        self.initramfs.write_text("MODULES=generated\nupdate_initramfs=yes\n")
        self.man_db = self.root / "man-db-auto-update"
        self.man_db.write_text("")
        sources = self.root / "apt"
        (sources / "sources.list.d").mkdir(parents=True)
        self.archive_list = sources / "patina-archive-mirrors.txt"
        # The first attempt: Canonical's archive, then kernel.org's independent mirror.
        self.archive = f"mirror+file:{self.archive_list}"
        self.ubuntu = sources / "sources.list.d/ubuntu.sources"
        self.ubuntu.write_text(
            "Types: deb\nURIs: mirror+file:/etc/apt/apt-mirrors.txt\nSuites: noble noble-updates\n"
            "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"
            "\nTypes: deb\nURIs: http://security.ubuntu.com/ubuntu\nSuites: noble-security\n"
        )
        self.legacy = sources / "sources.list"
        self.legacy.write_text("deb http://us-east-2.ec2.archive.ubuntu.com/ubuntu/ noble main\n")
        self.other = sources / "sources.list.d/other.list"
        self.other.write_text("deb https://packages.example.test/ubuntu noble main\n")
        ca_bundle = self.root / "ca-certificates.crt"
        ca_bundle.write_text("generated certificate bundle\n")
        os_release = self.root / "os-release"
        os_release.write_text("ID=ubuntu\nVERSION_ID=24.04\nVERSION_CODENAME=noble\n")
        self.environment = {
            "PATINA_OS_RELEASE": str(os_release), "PATINA_CA_CERTIFICATES": str(ca_bundle),
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "FAKE_LOG": str(self.log),
            "GITHUB_OUTPUT": str(self.root / "install-output"),
            "PATINA_APT_CONF": str(self.root / "apt.conf"), "PATINA_INITRAMFS_CONF": str(self.initramfs),
            "PATINA_MAN_DB_TRIGGER": str(self.man_db), "PATINA_APT_INSTALL_SECONDS": "7",
            "PATINA_APT_REFRESH_SECONDS": "5", "PATINA_APT_DOWNLOAD_SECONDS": "11", "PATINA_APT_SOURCES": str(sources),
        }

    def install(self, restored, fail="", github_actions="false", snapshot="", options="", **fixture):
        environment = os.environ | self.environment | {"FAKE_FAIL": fail, "GITHUB_ACTIONS": github_actions,
                                                      "PATINA_APT_SNAPSHOT_PACKAGES": snapshot,
                                                      "PATINA_APT_INSTALL_OPTIONS": options} | fixture
        result = subprocess.run(["bash", str(APT), str(self.root / "state"), restored, "generated-a", "generated-b"],
                                env=environment, capture_output=True, text=True)
        calls = self.log.read_text().splitlines() if self.log.exists() else []
        # Most assertions name only the apt action; the source selection has its own.
        distro = f" -o Dir::Etc::sourcelist={self.ubuntu} -o Dir::Etc::sourceparts=-"
        return result, [call.replace(distro, "") for call in calls if not call.startswith(("bound", "apt-cache"))], calls

    def test_cache_miss_refreshes_lists_once_and_bounds_every_apt_call(self):
        result, calls, raw = self.install("false")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["apt-get update -q -o APT::Update::Error-Mode=any", "apt-get install -q --download-only generated-a generated-b",
                                 "apt-get install -q --no-download generated-a generated-b"])
        self.assertEqual([call for call in raw if call.startswith("bound")], ["bound 5", "bound 5", "bound 11", "bound 7"])
        self.assertEqual((self.root / "install-output").read_text(), "refreshed=true\nsnapshot=false\n")

    def test_install_options_reach_the_download_and_every_install(self):
        result, calls, _ = self.install("false", fail="3", options="--no-remove")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["apt-get update -q -o APT::Update::Error-Mode=any",
                                 "apt-get install -q --download-only --no-remove generated-a generated-b",
                                 "apt-get install -q --no-download --no-remove generated-a generated-b",
                                 "dpkg --configure -a",
                                 "apt-get install -q --no-download --no-remove --fix-broken generated-a generated-b"])

    def test_shared_seed_downloads_the_superset_but_installs_the_requested_subset(self):
        result, calls, _ = self.install("false", snapshot="generated-a generated-b generated-extra")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("apt-get install -q --download-only generated-a generated-b generated-extra", calls)
        self.assertEqual(calls[-1], "apt-get install -q --no-download generated-a generated-b")
        self.assertEqual((self.root / "install-output").read_text(), "refreshed=true\nsnapshot=true\n")

    def test_failed_snapshot_download_still_installs_required_packages_without_publishing(self):
        result, calls, _ = self.install("false", fail="2", snapshot="generated-extra")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("apt-get install -q --download-only generated-a generated-b", calls)
        self.assertEqual((self.root / "install-output").read_text(), "refreshed=true\nsnapshot=false\n")

    def test_hosted_cold_install_uses_the_canonical_archive_first(self):
        result, calls, _ = self.install("false", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(sum("--download-only" in call for call in calls), 1)
        self.assertIn(f"URIs: {self.archive}\n", self.ubuntu.read_text())
        self.assertEqual(self.archive_list.read_text(), "https://archive.ubuntu.com/ubuntu/\tpriority:1\n"
                                                        "https://mirrors.edge.kernel.org/ubuntu/\tpriority:2\n")
        self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n", self.ubuntu.read_text())
        self.assertTrue((self.root / "state/ubuntu-archive").exists())

    def test_hosted_cold_install_restores_the_configured_mirror_on_failure(self):
        original = self.ubuntu.read_text()
        result, calls, _ = self.install("false", fail="2", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("trying the configured Ubuntu mirror", result.stdout)
        self.assertEqual(sum("--download-only" in call for call in calls), 2)
        self.assertEqual(self.ubuntu.read_text(), original)
        self.assertFalse((self.root / "state/ubuntu-archive").exists())

    def test_fetch_and_retry_use_only_the_signed_distro_source(self):
        original = self.ubuntu.read_text(), self.legacy.read_text(), self.other.read_text()
        result, _, raw = self.install("false", fail="1", github_actions="true")
        calls = [call for call in raw if not call.startswith(("bound", "apt-cache"))]
        self.assertEqual(result.returncode, 0, result.stderr)
        apt = f"apt-get -o Dir::Etc::sourcelist={self.ubuntu} -o Dir::Etc::sourceparts=-"
        self.assertEqual(calls, [
            f"{apt} update -q -o APT::Update::Error-Mode=any",
            f"{apt} update -q -o APT::Update::Error-Mode=any",
            f"{apt} install -q --download-only generated-a generated-b",
            f"{apt} install -q --no-download generated-a generated-b",
        ])
        self.assertIn(f"Using archive.ubuntu.com and mirrors.edge.kernel.org for {self.ubuntu}", result.stdout)
        self.assertNotIn(f"Using archive.ubuntu.com and mirrors.edge.kernel.org for {self.legacy}",
                         result.stdout.splitlines())
        self.assertEqual((self.ubuntu.read_text(), self.legacy.read_text(), self.other.read_text()), original)

    def test_distro_source_cache_hit_still_installs_offline(self):
        result, _, raw = self.install("true", github_actions="true")
        calls = [call for call in raw if not call.startswith(("bound", "apt-cache"))]
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [
            f"apt-get -o Dir::Etc::sourcelist={self.ubuntu} -o Dir::Etc::sourceparts=-"
            " install -q --no-download generated-a generated-b",
        ])

    def test_an_image_without_the_distro_source_file_uses_its_configured_sources(self):
        self.ubuntu.unlink()
        result, calls, _ = self.install("false", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls[0], "apt-get update -q -o APT::Update::Error-Mode=any")
        self.assertEqual(self.legacy.read_text(), f"deb {self.archive} noble main\n")

    def enable_deb_src(self, fail=""):
        script = ROOT / "tools/ci/enable-deb-src.sh"
        result = subprocess.run(["bash", str(script)], env=os.environ | self.environment | {"FAKE_FAIL": fail},
                                capture_output=True, text=True)
        update = [line for line in self.log.read_text().splitlines() if " update" in line]
        return result, update

    def test_source_indexes_are_refreshed_from_the_distro_source_alone(self):
        result, update = self.enable_deb_src()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Types: deb deb-src\n", self.ubuntu.read_text())
        self.assertEqual(update, [f"apt-get -o Dir::Etc::sourcelist={self.ubuntu} -o Dir::Etc::sourceparts=- update"
                                  " -o APT::Update::Error-Mode=any"])

    def test_source_packages_use_the_runner_mirror_list_not_the_archive_alone(self):
        configured = self.ubuntu.read_text()
        result, _, _ = self.install("false", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "apt/patina-configured/ubuntu.sources").read_text(), configured)
        self.assertIn(f"URIs: {self.archive}\n", self.ubuntu.read_text())
        self.log.unlink()
        result, update = self.enable_deb_src()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("runner's configured Ubuntu mirrors", result.stdout)
        # One refresh, already through the mirror list: no switch-and-retry.
        self.assertEqual(len(update), 1)
        changed = self.ubuntu.read_text()
        self.assertIn("URIs: mirror+file:/etc/apt/apt-mirrors.txt\n", changed)
        self.assertNotIn(self.archive, changed)
        self.assertEqual(changed.count("Types: deb deb-src\n"), 2)
        self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n", changed)

    def test_source_packages_also_use_kernel_org_after_the_runner_mirrors(self):
        sources = self.ubuntu.parents[1]
        (sources / "apt-mirrors.txt").write_text("http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n"
                                                 "https://archive.ubuntu.com/ubuntu/\tpriority:2\n")
        result, update = self.enable_deb_src()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(update), 1)
        self.assertEqual((sources / "patina-mirrors.txt").read_text(),
                         "http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n"
                         "https://archive.ubuntu.com/ubuntu/\tpriority:2\n"
                         "https://mirrors.edge.kernel.org/ubuntu/\tpriority:3\n")
        changed = self.ubuntu.read_text()
        # The security entry too: every Ubuntu archive mirror carries noble-security.
        self.assertEqual(changed.count(f"URIs: mirror+file:{sources}/patina-mirrors.txt\n"), 2)
        self.assertEqual(changed.count("Types: deb deb-src\n"), 2)
        self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n", changed)

    def test_a_failed_source_refresh_fails_without_another_attempt(self):
        result, update = self.enable_deb_src(fail="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(update), 1)

    def test_a_later_call_in_the_job_falls_back_to_the_runner_mirrors(self):
        configured = self.ubuntu.read_text()
        result, _, _ = self.install("false", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.log.unlink()
        # package-linux.sh's second call finds the archive already selected; its
        # failed fetch must restore the runner's entries, not try the archive again.
        result, calls, _ = self.install("false", fail="2", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("(already selected)", result.stdout)
        self.assertIn("trying the configured Ubuntu mirror", result.stdout)
        self.assertNotIn("trying the Ubuntu archive", result.stdout)
        self.assertEqual(self.ubuntu.read_text(), configured)
        self.assertFalse((self.root / "apt/patina-configured/ubuntu.sources").exists())
        self.assertFalse((self.root / "state/ubuntu-archive").exists())

    def test_restoring_the_configured_mirror_forgets_the_saved_entries(self):
        result, _, _ = self.install("false", fail="2", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / "apt/patina-configured/ubuntu.sources").exists())

    def test_an_archive_cache_reuses_its_source_and_installs_offline(self):
        marker = self.root / "state/ubuntu-archive"
        marker.parent.mkdir()
        marker.touch()
        result, calls, _ = self.install("true", github_actions="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["apt-get install -q --no-download generated-a generated-b"])
        self.assertIn(f"URIs: {self.archive}\n", self.ubuntu.read_text())
        self.assertEqual((self.root / "install-output").read_text(), "refreshed=false\nsnapshot=false\n")

    def test_cache_hit_installs_without_contacting_the_mirror(self):
        result, calls, _ = self.install("true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["apt-get install -q --no-download generated-a generated-b"])
        self.assertEqual((self.root / "install-output").read_text(), "refreshed=false\nsnapshot=false\n")

    def test_an_incomplete_cache_falls_back_to_fresh_downloads(self):
        result, calls, _ = self.install("true", fail="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("cached apt install failed", result.stdout)
        self.assertEqual(calls, ["apt-get install -q --no-download generated-a generated-b", "dpkg --configure -a",
                                 "apt-get update -q -o APT::Update::Error-Mode=any", "apt-get install -q --download-only generated-a generated-b",
                                 "apt-get install -q --no-download generated-a generated-b"])

    def test_failed_download_switches_mirrors_before_install(self):
        result, calls, _ = self.install("false", fail="2")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("trying the Ubuntu archive", result.stdout)
        self.assertEqual(calls, ["apt-get update -q -o APT::Update::Error-Mode=any", "apt-get install -q --download-only generated-a generated-b",
                                 "apt-get update -q -o APT::Update::Error-Mode=any", "apt-get install -q --download-only generated-a generated-b",
                                 "apt-get install -q --no-download generated-a generated-b"])
        changed = self.ubuntu.read_text()
        self.assertIn(f"URIs: {self.archive}\n", changed)
        self.assertIn("URIs: http://security.ubuntu.com/ubuntu\n", changed)
        self.assertIn("Suites: noble noble-updates\n", changed)
        self.assertIn("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n", changed)
        self.assertIn("http://us-east-2.ec2.archive.ubuntu.com/ubuntu/", self.legacy.read_text())
        self.assertEqual(self.other.read_text(), "deb https://packages.example.test/ubuntu noble main\n")

    def test_empty_refresh_retries_with_an_independent_signed_source(self):
        original = self.ubuntu.read_text().replace("mirror+file:/etc/apt/apt-mirrors.txt",
                                                   "mirror+file:/etc/apt/new-mirrors.txt")
        self.ubuntu.write_text(original)
        result, _, raw = self.install("true", fail="1", github_actions="true", FAKE_EMPTY="true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("APT has no candidate for generated-a after refresh", result.stdout)
        self.assertIn("APT has no candidate for generated-b after refresh", result.stdout)
        source = self.ubuntu.parents[1] / "patina-ubuntu.sources"
        self.assertIn(f"Using independent Ubuntu source {source}", result.stdout)
        self.assertEqual(source.read_text(), f"Types: deb\nURIs: {self.archive}\n"
                         "Suites: noble noble-updates noble-security\n"
                         "Components: main restricted universe multiverse\nArchitectures: amd64\n"
                         "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n")
        self.assertEqual(self.ubuntu.read_text(), original)
        self.assertEqual(sum(" update " in call for call in raw), 2)
        self.assertEqual(sum("--download-only" in call for call in raw), 1)
        self.assertIn(f"apt-cache -o Dir::Etc::sourcelist={source} -o Dir::Etc::sourceparts=-"
                      " policy generated-a generated-b", raw)
        self.assertIn(f"apt-get -o Dir::Etc::sourcelist={source} -o Dir::Etc::sourceparts=-"
                      " install -q --no-download generated-a generated-b", raw)
        self.assertTrue((self.root / "state/ubuntu-fallback").exists())
        self.log.unlink()
        source.unlink()
        restored, _, raw = self.install("true")
        self.assertEqual(restored.returncode, 0, restored.stderr)
        self.assertEqual(raw, ["bound 7", f"apt-get -o Dir::Etc::sourcelist={source} -o Dir::Etc::sourceparts=-"
                               " install -q --no-download generated-a generated-b"])

    def test_one_missing_candidate_prevents_download_even_after_fallback(self):
        result, _, raw = self.install("false", github_actions="true", FAKE_MISSING="generated-b",
                                      FAKE_FALLBACK_EMPTY="true", FAKE_ARCH="arm64")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("APT has no candidate for generated-b after refresh", result.stdout)
        self.assertNotIn("APT has no candidate for generated-a", result.stdout)
        self.assertEqual(sum(" update " in call for call in raw), 3)
        self.assertFalse(any("--download-only" in call for call in raw))
        source = self.ubuntu.parents[1] / "patina-ubuntu.sources"
        self.assertIn("URIs: https://ports.ubuntu.com/ubuntu-ports/\n", source.read_text())
        self.assertIn("Architectures: arm64\n", source.read_text())

    def test_offline_install_failure_repairs_dpkg_without_another_download(self):
        result, calls, _ = self.install("false", fail="3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("offline apt install failed", result.stdout)
        self.assertEqual(calls[-2:], ["dpkg --configure -a",
                                      "apt-get install -q --no-download --fix-broken generated-a generated-b"])
        self.assertEqual(sum("--download-only" in call for call in calls), 1)

    def test_the_cache_keeps_no_truncated_downloads(self):
        partial = self.root / "state/archives/partial"
        partial.mkdir(parents=True)
        (partial / "generated.deb").write_text("truncated")
        result, _, _ = self.install("false")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(partial.is_dir())
        self.assertEqual(list(partial.iterdir()), [])

    def test_failure_on_all_sources_fails_the_step(self):
        result, calls, _ = self.install("false", fail="2 4 6")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len([call for call in calls if call.startswith("apt-get") and "--download-only" in call]), 3)

    def test_apt_retries_times_out_and_skips_slow_triggers(self):
        result, _, _ = self.install("false")
        self.assertEqual(result.returncode, 0, result.stderr)
        conf = Path(self.environment["PATINA_APT_CONF"]).read_text()
        state = self.root / "state"
        for line in ('Acquire::Retries "2";', 'Acquire::http::Timeout "30";', 'Acquire::https::Timeout "30";',
                     f'Dir::State::Lists "{state}/lists";', f'Dir::Cache::Archives "{state}/archives";',
                     'Binary::apt-get::APT::Keep-Downloaded-Packages "true";'):
            self.assertIn(line, conf)
        self.assertIn("update_initramfs=no", self.initramfs.read_text())
        self.assertIn("MODULES=generated", self.initramfs.read_text())
        self.assertFalse(self.man_db.exists())
        self.assertIn("man-db/auto-update boolean false", Path(f"{self.log}.debconf").read_text())

    def test_setup_caches_packages_per_runner_image_and_package_list(self):
        self.assertIn("bash tools/ci/apt-install.sh", SETUP)
        self.assertIn("ImageVersion", SETUP)
        self.assertIn('prefix="apt-v4-', SETUP)
        self.assertNotIn('cat tools/ci/apt-install.sh', SETUP)
        self.assertIn("${{ inputs.apt-packages }}", SETUP)
        # Android native builds can reuse host packages with fresh Cargo outputs.
        self.assertIn("steps.apt.outputs.key != '' && (inputs.cache == 'true' || inputs.apt-cache == 'true')", SETUP)
        self.assertIn("github.event_name == 'push' && github.ref == 'refs/heads/master'", SETUP)
        self.assertIn("steps.packages.outputs.snapshot == 'true'", SETUP)
        self.assertNotIn("sudo apt-get", SETUP)
        self.assertIn("continue-on-error: true", SETUP.split("actions/cache/save", 1)[1].split("- ", 1)[0])

    def test_linux_candidate_reuses_package_downloads_and_sources_with_a_fresh_build(self):
        workflow = (ROOT / ".github/workflows/unsigned-candidate.yml").read_text()
        desktop = workflow.split("  package:\n", 1)[1].split("  sbom:\n", 1)[0]
        self.assertIn("cache: 'false'", desktop)
        self.assertIn("apt-cache: ${{ matrix.platform == 'linux' && 'true' || 'false' }}", desktop)
        self.assertIn("uses: ./.github/actions/linux-sources", desktop)
        action = (ROOT / ".github/actions/linux-sources/action.yml").read_text()
        self.assertIn("restore-keys: ${{ steps.identity.outputs.restore-prefixes }}", action)
        # Exact v2 entries carry the verified file records; v1 entries only supply bytes.
        self.assertIn('prefix="linux-sources-v2-$architecture-"', action)
        self.assertIn('echo "linux-sources-v1-$architecture-"', action)
        # The archive refresh runs only when the cache does not cover the package.
        collect = action.split("- name: Collect and verify sources", 1)[1]
        self.assertLess(collect.index("native-sources.py linux-covered target/Patina.AppDir"),
                        collect.index("bash tools/ci/enable-deb-src.sh"))
        self.assertIn("else\n          bash tools/ci/enable-deb-src.sh\n        fi", collect)

    def test_image_refresh_can_restore_the_same_package_archives(self):
        script = SETUP.split("    - name: Identify the Linux packages\n", 1)[1]
        script = textwrap.dedent(script.split("      run: |\n", 1)[1].split("    - uses:", 1)[0])
        output = self.root / "output"
        common = os.environ | self.environment | {
            "PREREQUISITES": "android-smoke", "EXTRA_PACKAGES": "", "RUNNER_TEMP": str(self.root),
            "GITHUB_OUTPUT": str(output),
        }

        def identity(image, extra=""):
            output.write_text("")
            subprocess.run(["bash", "-euo", "pipefail", "-c", script], cwd=ROOT, check=True,
                           env=common | {"ImageVersion": image, "EXTRA_PACKAGES": extra})
            return dict(line.split("=", 1) for line in output.read_text().splitlines())

        snapshot = set(identity("2026.1")["snapshot"].split())
        for prerequisites in ("host", "android", "android-smoke", "android-check", "store"):
            output.write_text("")
            subprocess.run(["bash", "-euo", "pipefail", "-c", script], cwd=ROOT, check=True,
                           env=common | {"PREREQUISITES": prerequisites})
            packages = next(line.removeprefix("packages=") for line in output.read_text().splitlines()
                            if line.startswith("packages="))
            self.assertLessEqual(set(packages.split()), snapshot, prerequisites)
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            lines = workflow.read_text().splitlines()
            for index, line in enumerate(lines):
                match = re.match(r"^( +)apt-packages: *(.*)$", line)
                if match is None:
                    continue
                indentation, value = match.groups()
                if value in (">", ">-", "|", "|-"):
                    continuation = []
                    for line in lines[index + 1:]:
                        if not line.startswith(indentation + " "):
                            break
                        continuation.append(line.strip())
                    value = " ".join(continuation)
                for expression in re.findall(r"\$\{\{(.*?)\}\}", value):
                    branches = re.search(r"&&\s*'([^']*)'\s*\|\|\s*'([^']*)'\s*$", expression)
                    self.assertIsNotNone(branches, f"{workflow.name} uses an unsupported package expression")
                    value = value.replace("${{" + expression + "}}", " ".join(branches.groups()))
                self.assertLessEqual(set(value.strip("'\"").split()), snapshot, workflow.name)

        old = identity("2026.1")
        new = identity("2026.2")
        self.assertNotEqual(old["key"], new["key"])
        self.assertTrue(old["key"].startswith(new["restore-prefix"]))
        self.assertTrue(new["key"].startswith(new["restore-prefix"]))
        extra = identity("2026.2", "generated-pkg")
        self.assertEqual(new["key"], extra["key"])
        self.assertNotEqual(new["packages"], extra["packages"])
        self.assertIn("restore-keys: ${{ steps.apt.outputs.restore-prefix }}", SETUP)
        self.assertIn("APT_RESTORED: ${{ steps.apt-cache.outputs.cache-matched-key != '' }}", SETUP)

    def test_every_setup_step_has_its_own_timeout(self):
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = workflow.read_text(encoding="utf-8")
            for step in steps(text):
                if re.search(r"(?m)^\s*(- )?uses: ['\"]?\./\.github/actions/setup['\"]?\s*$", step):
                    with self.subTest(workflow=workflow.name):
                        self.assertRegex(step, r"(?m)^\s*(- )?timeout-minutes: \d+\s*$")

    def test_step_scan_finds_keys_in_any_order(self):
        found = steps("    steps:\n      - name: generated\n        uses: ./.github/actions/setup\n"
                      "        with:\n          cache: 'true'\n        timeout-minutes: 9\n      - run: generated\n")
        self.assertEqual(len(found), 2)
        self.assertIn("timeout-minutes: 9", found[0])
        self.assertNotIn("run: generated", found[0])


class CachePruning(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("prune", ROOT / "tools/ci/prune-caches.py")
        self.prune = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.prune)
        self.environment = {"GITHUB_REPOSITORY": self.prune.REPOSITORY, "GITHUB_REF": self.prune.MASTER}
        self.successful_run = {
            "head_sha": "a" * 40, "event": "push", "head_branch": "master", "path": self.prune.VALIDATION_PATH,
            "head_repository": {"full_name": self.prune.REPOSITORY}, "conclusion": "success",
            "run_started_at": "2026-01-01T02:00:00Z", "updated_at": "2026-01-01T03:00:00Z",
        }

    def test_retired_linux_package_cache_keeps_recent_accesses_and_other_refs(self):
        prune = self.prune
        old = {"id": 1, "key": "v0-rust-desktop-package-v2-linux-0123456789abcdef-app-Linux-x64",
               "ref": prune.MASTER, "created_at": "2026-01-01T01:00:00Z", "last_accessed_at": "2026-01-01T01:10:00Z"}
        entries = [old, {**old, "id": 2, "last_accessed_at": "2026-01-01T02:20:00Z"},
                   {**old, "id": 3, "ref": "refs/pull/7/merge"},
                   {**old, "id": 4, "key": "v0-rust-desktop-package-macos-v3-0123456789abcdef-app-Darwin-arm64"}]
        start = prune.timestamp("2026-01-01T02:00:00Z")
        end = prune.timestamp("2026-01-01T03:00:00Z")
        self.assertEqual([row["id"] for row in prune.superseded(entries, start, end)], [1])

    def test_gradle_caches_keep_only_masters_newest_and_retire_setup_java_copies(self):
        prune = self.prune

        def entry(number, key, created, accessed, ref=prune.MASTER):
            return {"id": number, "key": key, "ref": ref,
                    "created_at": f"2026-01-01T{created}:00Z", "last_accessed_at": f"2026-01-01T{accessed}:00Z"}

        entries = [
            entry(1, "gradle-v1-Linux-X64-" + "a" * 64, "01:00", "01:10"),
            entry(2, "gradle-v1-Linux-X64-" + "b" * 64, "02:10", "02:10"),
            entry(3, "gradle-v1-Linux-X64-" + "c" * 64, "01:00", "01:00", "refs/pull/7/merge"),
            entry(4, "setup-java-Linux-x64-gradle-" + "d" * 64, "01:00", "01:00"),
            entry(5, "setup-java-Linux-x64-gradle-" + "e" * 64, "01:00", "02:20"),
            entry(6, "setup-java-jdk-v1-Linux-x64-" + "f" * 40, "01:00", "01:00"),
            # The wrapper is its own family: a newer dependency cache keeps it.
            entry(7, "gradle-wrapper-v1-Linux-X64-" + "a" * 64, "01:00", "01:00"),
        ]
        start = prune.timestamp("2026-01-01T02:00:00Z")
        end = prune.timestamp("2026-01-01T03:00:00Z")
        self.assertEqual({row["id"] for row in prune.superseded(entries, start, end)}, {1, 4})
        entries.append(entry(8, "gradle-wrapper-v1-Linux-X64-" + "b" * 64, "02:10", "02:10"))
        self.assertEqual({row["id"] for row in prune.superseded(entries, start, end)}, {1, 4, 7})
        self.assertIsNone(prune.family("gradle-v1-Linux-X64-not-a-hash"))

    def test_keep_the_replacement_recently_used_caches_tools_and_other_refs(self):
        prune = self.prune

        def entry(number, key, created, accessed, ref=prune.MASTER):
            return {"id": number, "key": key, "ref": ref,
                    "created_at": f"2026-01-01T{created}:00Z", "last_accessed_at": f"2026-01-01T{accessed}:00Z"}

        entries = [
            entry(1, "v0-rust-host-v2-old-test-Linux-x64-a-b", "01:00", "01:10"),
            entry(2, "v0-rust-host-v2-new-test-Linux-x64-a-c", "02:10", "02:10"),
            entry(3, "v0-rust-host-v2-used-test-Linux-x64-a-d", "01:00", "02:20"),
            entry(4, "v0-rust-host-v2-old-test-Darwin-arm64-a-d", "01:00", "01:00"),
            entry(5, "v0-rust-host-v2-old-test-Linux-x64-a-e", "01:00", "01:00", "refs/pull/7/merge"),
            entry(6, "nsh-cli-Linux-X64-synthetic", "01:00", "01:00"),
            entry(7, "v0-rust-ios-compile-v1-retired", "01:00", "01:00"),
            entry(8, "apt-v3-ubuntu24.04-amd64-synthetic", "01:00", "01:00"),
        ]
        start = prune.timestamp("2026-01-01T02:00:00Z")
        end = prune.timestamp("2026-01-01T03:00:00Z")
        self.assertEqual({row["id"] for row in prune.superseded(entries, start, end)}, {1, 7})
        entries.extend([
            entry(9, "apt-v4-ubuntu24.04-amd64-0123456789abcdef-2026.1", "02:10", "02:10"),
            entry(10, "apt-v4-ubuntu24.04-amd64-0123456789abcdef-2026.0", "01:00", "01:00"),
        ])
        self.assertEqual({row["id"] for row in prune.superseded(entries, start, end)}, {1, 7, 8})
        next_start = prune.timestamp("2026-01-01T04:00:00Z")
        next_end = prune.timestamp("2026-01-01T05:00:00Z")
        self.assertEqual({row["id"] for row in prune.superseded(entries, next_start, next_end)}, {1, 3, 7, 8})
        entries.extend([
            entry(11, "v0-rust-android-smoke-x86_64-v5-0123456789abcdef-old-build-Linux-x64", "01:00", "01:00"),
            entry(12, "v0-rust-android-smoke-x86_64-v5-0123456789abcdef-new-build-Linux-x64", "02:10", "02:10"),
            entry(13, "v0-rust-android-smoke-x86_64-v5-fedcba9876543210-old-build-Linux-x64", "01:00", "01:00"),
        ])
        self.assertEqual({row["id"] for row in prune.superseded(entries, next_start, next_end)}, {1, 3, 7, 8, 11})
        windows_compiler = "0" * 64
        self.assertEqual(prune.family(f"v0-rust-windows-native-v1-{windows_compiler}-app-Windows_NT-x64-a-b"),
                         ("rust", "windows-native-v1", windows_compiler, "Windows_NT-x64"))

    def test_the_linux_app_part_cache_is_pruned_apart_from_the_core_part_cache(self):
        prune = self.prune
        core = "v0-rust-host-v2-0123abcd-host-Linux-x64-a-b"
        app = "v0-rust-host-v2-app-0123abcd-host-Linux-x64-a-b"
        self.assertEqual(prune.family(core)[:2], ("rust", "host-v2"))
        self.assertEqual(prune.family(app)[:2], ("rust", "host-v2-app"))

        def entry(number, key, created):
            return {"id": number, "key": key, "ref": prune.MASTER,
                    "created_at": f"2026-01-01T{created}:00Z", "last_accessed_at": f"2026-01-01T{created}:00Z"}

        # Both parts save on one run: each is the newest of its own family, so neither is pruned.
        entries = [entry(1, core, "02:10"), entry(2, app, "02:20")]
        start = prune.timestamp("2026-01-01T02:00:00Z")
        end = prune.timestamp("2026-01-01T03:00:00Z")
        self.assertEqual(prune.superseded(entries, start, end), [])
        # An older app cache is still replaced by a newer app cache.
        older = entry(3, app.replace("0123abcd", "4567ef01"), "01:00")
        self.assertEqual({row["id"] for row in prune.superseded([*entries, older], start, end)}, {3})

    def test_old_successful_master_attempt_cannot_prune_the_current_generation(self):
        prune = self.prune
        with tempfile.TemporaryDirectory() as directory:
            event = Path(directory) / "event.json"
            event.write_text(json.dumps({"workflow_run": self.successful_run}))
            with (patch.dict(os.environ, self.environment | {"GITHUB_EVENT_PATH": str(event), "GITHUB_EVENT_NAME": "workflow_run"}),
                  patch.object(prune.subprocess, "check_output", return_value="b" * 40 + "\n") as gh,
                  patch.object(prune.subprocess, "run") as mutate,
                  patch.object(sys, "argv", ["prune-caches.py", "--apply"])):
                prune.main()
            gh.assert_called_once()
            mutate.assert_not_called()

    def test_schedule_uses_the_last_success_and_leaves_unvalidated_replacements(self):
        prune = self.prune

        def entry(number, platform, created, accessed):
            return {
                "id": number, "key": f"v0-rust-host-v2-test-{platform}-a-{number}", "ref": prune.MASTER,
                "created_at": f"2026-01-01T{created}:00Z", "last_accessed_at": f"2026-01-01T{accessed}:00Z",
            }

        entries = [
            entry(1, "Darwin-arm64", "01:00", "02:05"),
            entry(2, "Darwin-arm64", "02:10", "02:10"),
            entry(3, "Darwin-arm64", "01:30", "03:15"),
            entry(4, "Linux-x64", "01:00", "01:15"),
            entry(5, "Linux-x64", "03:30", "03:30"),
        ]
        replies = [json.dumps({"workflow_runs": [self.successful_run]}), json.dumps([{"actions_caches": entries}])]
        with (patch.dict(os.environ, self.environment | {"GITHUB_EVENT_NAME": "schedule"}),
              patch.object(prune.subprocess, "check_output", side_effect=replies) as gh,
              patch.object(prune.subprocess, "run") as mutate,
              patch.object(sys, "argv", ["prune-caches.py", "--apply"])):
            prune.main()
        request = gh.call_args_list[0].args[0]
        self.assertIn("branch=master", request)
        self.assertIn("event=push", request)
        self.assertIn("status=success", request)
        self.assertEqual(gh.call_count, 2)
        mutate.assert_called_once_with(
            ["gh", "api", "--method", "DELETE", f"repos/{prune.REPOSITORY}/actions/caches/1"], check=True, timeout=30,
        )

    def test_manual_pruning_waits_for_a_successful_run(self):
        prune = self.prune
        with (patch.dict(os.environ, self.environment | {"GITHUB_EVENT_NAME": "workflow_dispatch"}),
              patch.object(prune.subprocess, "check_output", return_value='{"workflow_runs": []}') as gh,
              patch.object(prune.subprocess, "run") as mutate,
              patch.object(sys, "argv", ["prune-caches.py", "--apply"])):
            prune.main()
        gh.assert_called_once()
        mutate.assert_not_called()

    def test_manual_pruning_rejects_a_non_master_dispatch(self):
        prune = self.prune
        environment = self.environment | {"GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/feature"}
        with patch.object(prune.subprocess, "check_output") as gh, self.assertRaises(ValueError):
            prune.pruning_window(environment)
        gh.assert_not_called()


def steps(text):
    """Each workflow step's lines, whatever order its keys are written in."""
    found, current, indent = [], None, None
    for line in text.splitlines():
        match = re.match(r"( *)- ", line)
        stripped = len(line) - len(line.lstrip(" "))
        if match and (indent is None or len(match[1]) == indent):
            if current is not None:
                found.append("\n".join(current))
            current, indent = [line], len(match[1])
        elif current is not None and line.strip() and stripped <= indent:
            found.append("\n".join(current))
            current, indent = None, None
        elif current is not None:
            current.append(line)
    if current is not None:
        found.append("\n".join(current))
    return found


@unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "the smoke image's mirror helper uses a POSIX shell")
class SmokeImageMirrors(unittest.TestCase):
    """The Ubuntu smoke image installs through the runner's mirror list (#539's outage class)."""
    SCRIPT = ROOT / "tools/ci/apt-mirrors.sh"
    RUNNER_LIST = ("http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n"
                   "https://archive.ubuntu.com/ubuntu/\tpriority:2\n"
                   "https://security.ubuntu.com/ubuntu/\tpriority:3\n")
    # Hosted apart from Canonical and Azure; after the runner's own mirrors.
    KERNEL_ORG = "https://mirrors.edge.kernel.org/ubuntu/\tpriority:4\n"
    IMAGE_SOURCES = ("Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/\nSuites: noble noble-updates noble-backports\n"
                     "Components: main universe restricted multiverse\n"
                     "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n\n"
                     "Types: deb\nURIs: http://security.ubuntu.com/ubuntu/\nSuites: noble-security\n"
                     "Components: main universe restricted multiverse\n"
                     "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n")

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.apt = self.root / "apt"
        (self.apt / "sources.list.d").mkdir(parents=True)
        self.sources = self.apt / "sources.list.d/ubuntu.sources"
        self.sources.write_text(self.IMAGE_SOURCES)

    def helper(self, *arguments, stdin="", certificates=True):
        bundle = self.root / "ca-certificates.crt"
        bundle.write_text("generated certificate bundle\n" if certificates else "")
        return subprocess.run(["sh", str(self.SCRIPT), *arguments], input=stdin, capture_output=True, text=True,
                              env=os.environ | {"PATINA_CA_CERTIFICATES": str(bundle)})

    def test_an_image_without_certificates_reaches_every_mirror_over_http(self):
        result = self.helper("use", str(self.apt), stdin=self.RUNNER_LIST + self.KERNEL_ORG, certificates=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        # A bare ubuntu image cannot verify TLS; its archive keys still check every index.
        self.assertEqual((self.apt / "patina-mirrors.txt").read_text(),
                         (self.RUNNER_LIST + self.KERNEL_ORG).replace("https://", "http://"))

    def test_the_runner_list_keeps_only_ubuntu_archive_urls(self):
        listing = self.root / "apt-mirrors.txt"
        listing.write_text(self.RUNNER_LIST + "ftp://generated.example.test/ubuntu/\n"
                           "http://generated.example.test/other/\n$(touch /tmp/x)\n")
        result = self.helper("list", str(listing))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, self.RUNNER_LIST + self.KERNEL_ORG)
        missing = self.helper("list", str(self.root / "absent.txt"))
        self.assertEqual((missing.returncode, missing.stdout), (0, ""))

    def test_kernel_org_is_added_once_and_after_the_runner_mirrors(self):
        listing = self.root / "apt-mirrors.txt"
        listing.write_text(self.RUNNER_LIST + self.KERNEL_ORG)
        self.assertEqual(self.helper("list", str(listing)).stdout, self.RUNNER_LIST + self.KERNEL_ORG)
        listing.write_text("http://mirror.example.test/ubuntu/\n")
        self.assertEqual(self.helper("list", str(listing)).stdout,
                         "http://mirror.example.test/ubuntu/\nhttps://mirrors.edge.kernel.org/ubuntu/\n")
        # No runner list: nothing, so a local container keeps the image's sources.
        listing.write_text("")
        self.assertEqual(self.helper("list", str(listing)).stdout, "")

    def test_every_image_source_uses_the_mirror_list_and_keeps_its_keys(self):
        result = self.helper("use", str(self.apt), stdin=self.RUNNER_LIST)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.apt / "patina-mirrors.txt").read_text(), self.RUNNER_LIST)
        changed = self.sources.read_text()
        self.assertEqual(changed.count(f"URIs: mirror+file:{self.apt}/patina-mirrors.txt\n"), 2)
        self.assertNotIn("archive.ubuntu.com", changed)
        self.assertNotIn("security.ubuntu.com", changed)
        self.assertEqual(changed.count("Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"), 2)
        self.assertIn("Suites: noble-security\n", changed)
        self.assertIn("azure.archive.ubuntu.com", result.stdout)

    def test_without_a_list_the_image_keeps_its_own_sources(self):
        for stdin in ("", "\n", "http://generated.example.test/other/\n"):
            with self.subTest(stdin=stdin):
                result = self.helper("use", str(self.apt), stdin=stdin)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.sources.read_text(), self.IMAGE_SOURCES)
                self.assertFalse((self.apt / "patina-mirrors.txt").exists())

    def test_the_smoke_image_build_passes_the_runner_list(self):
        dockerfile = (ROOT / "tools/ci/Dockerfile.appimage-smoke").read_text()
        install = dockerfile.split("RUN ", 1)[1]
        self.assertTrue(install.startswith('printf \'%s\\n\' "$APT_MIRRORS" | sh /usr/local/bin/apt-mirrors.sh use'))
        self.assertLess(install.index("apt-mirrors.sh use"), install.index("apt-get update"))
        self.assertIn('ARG APT_MIRRORS=""', dockerfile)
        self.assertIn("COPY apt-mirrors.sh /usr/local/bin/apt-mirrors.sh", dockerfile)
        images = (ROOT / "tools/ci/smoke-images.py").read_text()
        self.assertIn('"apt-mirrors.sh"), "list"]', images)
        self.assertIn('{"APT_MIRRORS": mirrors}', images)


def load_smoke_images():
    spec = importlib.util.spec_from_file_location("smoke_images", ROOT / "tools/ci/smoke-images.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class SmokeImages(unittest.TestCase):
    """Package jobs pull prebuilt smoke images that match their checkout, or build them."""

    def setUp(self):
        self.images = load_smoke_images()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        # A copy of the image inputs, so a test can change one without touching the tree.
        root = Path(directory.name)
        shutil.copytree(ROOT / "tools/ci", root / "tools/ci",
                        ignore=lambda folder, names: [name for name in names if name in ("fixtures", "android")])
        for name, value in (("ROOT", root), ("CONTEXT", root / "tools/ci")):
            patcher = patch.object(self.images, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.context = root / "tools/ci"

    def test_dependencies_are_the_ones_the_packages_declare(self):
        rpm, pacman = self.images.depends("rpm"), self.images.depends("pacman")
        self.assertEqual(rpm[:2], ["glibc >= 2.39", "gtk4 >= 4.14"])
        self.assertIn("libpipewire-0.3.so.0()(64bit)", rpm)
        self.assertEqual(pacman[:2], ["glibc>=2.39", "gtk4>=4.14"])
        # fpm's other options are not dependencies.
        self.assertNotIn("zstd", pacman)
        self.assertNotIn("--pacman-compression", pacman)
        self.assertEqual(self.images.build_args("rpm"), {"DEPENDS": "\n".join(rpm)})

    def test_each_tag_follows_every_input_of_its_image(self):
        tags = {name: self.images.digest(name) for name in self.images.IMAGES}
        self.assertEqual(len(set(tags.values())), 3)
        self.assertEqual([path.name for path in self.images.copied("appimage")], ["apt-mirrors.sh", "smoke-desktop.py"])

        # Bytes, not text: the digest hashes raw bytes, and a text write on
        # Windows would leave every file it restored with CRLF line endings.
        def changed(path, name, text):
            original = path.read_bytes()
            path.write_bytes(original.replace(*(part.encode() for part in text)))
            try:
                return self.images.digest(name) != tags[name]
            finally:
                path.write_bytes(original)

        self.assertTrue(changed(self.context / "Dockerfile.rpm-smoke", "rpm", ("procps-ng", "procps")))
        self.assertTrue(changed(self.context / "smoke-desktop.py", "pacman", ("import", "import  ")))
        self.assertTrue(changed(self.context / "apt-mirrors.sh", "appimage", ("set -eu", "set -eux")))
        self.assertTrue(changed(self.context / "package-linux.sh", "rpm", ("--depends gstreamer1 ", "")))
        self.assertTrue(changed(self.context / "package-linux.sh", "pacman", ("--depends libva ", "")))
        # A packaging change that leaves the dependencies alone keeps the published images.
        self.assertFalse(changed(self.context / "package-linux.sh", "rpm", ("Patina IPTV player", "Patina player")))
        self.assertFalse(changed(self.context / "package-linux.sh", "appimage", ("--depends gstreamer1 ", "")))

    def test_the_reference_is_on_this_repository_s_registry(self):
        with patch.dict(os.environ, {"GITHUB_REPOSITORY": "Generated-Owner/Generated-Repo"}):
            self.assertEqual(self.images.reference("rpm"),
                             f"ghcr.io/generated-owner/generated-repo/smoke-rpm:{self.images.digest('rpm')}")

    def run_prepare(self, pull_status=0, pull_timeout=False):
        calls = []

        def docker(*arguments, timeout=None):
            calls.append(arguments)
            if arguments[0] == "pull":
                if pull_timeout:
                    raise subprocess.TimeoutExpired("docker", timeout)
                return subprocess.CompletedProcess(arguments, pull_status)
            return subprocess.CompletedProcess(arguments, 0)

        with patch.object(self.images, "docker", docker), redirect_stdout(io.StringIO()) as output:
            self.images.main(["prepare", "pacman"])
        return calls, output.getvalue()

    def test_a_published_image_is_pulled_and_not_built(self):
        calls, output = self.run_prepare()
        reference = self.images.reference("pacman")
        self.assertEqual(calls, [("pull", "--quiet", reference), ("tag", reference, "patina-pacman-smoke")])
        self.assertIn("Using the prebuilt pacman smoke image", output)

    def test_a_missing_or_unreachable_image_is_built_in_the_job(self):
        for label, options in (("not published", {"pull_status": 1}), ("stalled", {"pull_timeout": True})):
            with self.subTest(label):
                calls, output = self.run_prepare(**options)
                self.assertEqual(calls[0][0], "pull")
                build = calls[1]
                self.assertEqual(build[:3], ("build", "-f", str(self.context / "Dockerfile.pacman-smoke")))
                self.assertIn("DEPENDS=" + "\n".join(self.images.depends("pacman")), build)
                self.assertEqual(build[-3:], ("-t", "patina-pacman-smoke", str(self.context)))
                self.assertNotIn("--pull", build)
                self.assertEqual(len(calls), 2)
                self.assertIn("building it from the distribution's mirrors", output)

    def test_publishing_pushes_a_fresh_build_under_its_digest(self):
        calls = []
        with patch.object(self.images, "docker", lambda *arguments, timeout=None: calls.append(arguments)
                          or subprocess.CompletedProcess(arguments, 0)), redirect_stdout(io.StringIO()):
            self.images.main(["publish", "rpm"])
        reference = self.images.reference("rpm")
        self.assertEqual(calls[0][0], "build")
        self.assertIn("--pull", calls[0])
        self.assertIn(reference, calls[0])
        self.assertTrue(any(value.startswith("org.opencontainers.image.source=https://github.com/") for value in calls[0]))
        self.assertEqual(calls[1], ("push", reference))

    def test_the_packages_install_offline_in_their_images(self):
        for name, offline, keyword in (("rpm", "dnf install -y --disablerepo='*' /packages/*.rpm", "dnf install"),
                                       ("pacman", "pacman -U --noconfirm /packages/*.pkg.tar.zst", "pacman -")):
            with self.subTest(name):
                dockerfile = (ROOT / f"tools/ci/Dockerfile.{name}-smoke").read_text()
                self.assertIn('ARG DEPENDS=""', dockerfile)
                install = dockerfile.split("RUN ", 1)[1]
                self.assertTrue(install.startswith("printf '%s\\n' \"$DEPENDS\" | sed '/^$/d' | xargs -d '\\n' "),
                                install)
                entrypoint = dockerfile.split("ENTRYPOINT ", 1)[1]
                # The first install is offline; a network one only follows its failure.
                self.assertEqual(entrypoint.index(keyword), entrypoint.index(offline))
                self.assertLess(entrypoint.index(offline), entrypoint.index("::warning::"))

    def test_the_package_check_uses_the_prebuilt_images(self):
        script = (ROOT / "tools/ci/check-linux-packages.sh").read_text()
        self.assertIn("python3 tools/ci/smoke-images.py prepare appimage rpm pacman\n", script)
        self.assertNotIn("docker build", script)
        self.assertIn("patina-appimage-smoke \\\n", script)
        self.assertIn('for format in rpm pacman; do\n  docker run --rm --init -v "$PWD/dist:/packages:ro" "patina-$format-smoke"',
                      script)

    def test_master_publishes_whenever_an_image_input_changes(self):
        workflow = (ROOT / ".github/workflows/smoke-images.yml").read_text()
        paths = re.findall(r"^      - (\S+)$", workflow.split("  schedule:", 1)[0], re.MULTILINE)
        inputs = {"tools/ci/Dockerfile.*-smoke", "tools/ci/package-linux.sh", "tools/ci/smoke-images.py",
                  ".github/workflows/smoke-images.yml"}
        unpatched = load_smoke_images()
        for name in unpatched.IMAGES:
            inputs.update(path.relative_to(ROOT).as_posix() for path in unpatched.copied(name))
        self.assertEqual(set(paths), inputs)
        self.assertIn("branches: [master]", workflow)
        self.assertIn("schedule:", workflow)
        self.assertIn("permissions: {}", workflow)
        self.assertIn("      packages: write\n", workflow)
        self.assertIn("if: github.repository == 'teng-lin/patina-iptv' && github.ref == 'refs/heads/master'", workflow)
        self.assertIn("python3 tools/ci/smoke-images.py publish appimage rpm pacman", workflow)


if __name__ == "__main__":
    unittest.main()
