#!/usr/bin/env python3
"""The app-only VPN engine ships in macOS and Windows packages, and a package without it fails."""
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def module(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


engine = module("check_macos_engine", "check-macos-engine.py")


def app(root, files=()):
    """A synthetic bundle holding `files` (paths below the .app)."""
    bundle = Path(root) / "Patina.app"
    for relative in files:
        path = bundle / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"synthetic")
    return bundle


class MacosEngineLocation(unittest.TestCase):
    def test_the_engine_must_be_in_contents_frameworks(self):
        with tempfile.TemporaryDirectory() as directory:
            ok = app(directory, ["Contents/Frameworks/libiptv_tunnel.dylib"])
            self.assertEqual(engine.check(ok, True, lambda path: []), [])
        for stray in ("Contents/MacOS/libiptv_tunnel.dylib", "Contents/Resources/libiptv_tunnel.dylib"):
            with self.subTest(stray=stray), tempfile.TemporaryDirectory() as directory:
                bad = app(directory, [stray])
                problems = engine.check(bad, True, lambda path: [])
                self.assertTrue(any("missing or empty" in p for p in problems), problems)
                self.assertTrue(any("outside Contents/Frameworks" in p for p in problems), problems)

    def test_a_package_without_the_engine_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = app(directory, ["Contents/MacOS/Patina"])
            self.assertTrue(any("missing or empty" in p for p in engine.check(bundle, True, lambda path: [])))
            (bundle / "Contents/Frameworks").mkdir()
            (bundle / "Contents/Frameworks/libiptv_tunnel.dylib").write_bytes(b"")
            self.assertTrue(any("missing or empty" in p for p in engine.check(bundle, True, lambda path: [])))

    def test_a_build_without_vpn_must_not_carry_the_engine(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = app(directory, ["Contents/MacOS/Patina"])
            self.assertEqual(engine.check(bundle, False), [])
            app(directory, ["Contents/Frameworks/libiptv_tunnel.dylib"])
            self.assertTrue(any("unexpected" in p for p in engine.check(bundle, False)))

    def test_the_inspection_result_fails_the_package(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = app(directory, ["Contents/Frameworks/libiptv_tunnel.dylib"])
            problems = engine.check(bundle, True, lambda path: ["does not export patina_tunnel_v1"])
            self.assertEqual(len(problems), 1)
            self.assertIn("does not export", problems[0])

    def test_the_command_reads_patina_vpn(self):
        script = Path(__file__).with_name("check-macos-engine.py")
        with tempfile.TemporaryDirectory() as directory:
            bundle = app(directory, ["Contents/MacOS/Patina"])
            base = {k: v for k, v in os.environ.items() if k != "PATINA_VPN"}
            for value, expected in (("0", 0), ("1", 1), (None, 1)):
                env = dict(base, **({"PATINA_VPN": value} if value else {}))
                result = subprocess.run([sys.executable, str(script), str(bundle)], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, expected == 0, (value, result.stderr))


@unittest.skipUnless(sys.platform == "darwin" and shutil.which("cc") and shutil.which("codesign"),
                     "Mach-O inspection needs macOS developer tools")
class MacosEngineMachO(unittest.TestCase):
    """Real Mach-O libraries, built here: the entry point, install name and signature."""

    def build(self, directory, entry="patina_tunnel_v1", name="@rpath/libiptv_tunnel.dylib", sign=True):
        source = Path(directory) / "engine.c"
        source.write_text(f"int {entry}(void) {{ return 1; }}\n")
        bundle = app(directory, ["Contents/MacOS/Patina"])
        library = bundle / "Contents/Frameworks/libiptv_tunnel.dylib"
        library.parent.mkdir(parents=True)
        subprocess.run(["cc", "-dynamiclib", "-o", str(library), str(source), "-install_name", name], check=True)
        if sign:
            subprocess.run(["codesign", "--force", "--sign", "-", str(library)], check=True, capture_output=True)
        return bundle

    def test_a_correct_engine_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(engine.check(self.build(directory)), [])

    def test_a_library_without_the_entry_point_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            problems = engine.check(self.build(directory, entry="other"))
            self.assertTrue(any("does not export patina_tunnel_v1" in p for p in problems), problems)

    def test_a_build_directory_install_name_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            problems = engine.check(self.build(directory, name="/build/target/libiptv_tunnel.dylib"))
            self.assertTrue(any("install name" in p for p in problems), problems)

    def test_a_modified_library_fails_its_signature(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = self.build(directory)
            library = bundle / "Contents/Frameworks/libiptv_tunnel.dylib"
            data = bytearray(library.read_bytes())
            # A byte inside the hashed pages; the signature's own blob is at the end.
            data[len(data) // 4] ^= 1
            library.write_bytes(bytes(data))
            problems = engine.check(bundle)
            self.assertTrue(any("signature" in p for p in problems), problems)


class Scripts(unittest.TestCase):
    def test_package_macos_builds_the_engine_and_bundles_it_before_the_checks(self):
        script = (ROOT / "tools/package-macos.sh").read_text()
        self.assertIn("export PATINA_VPN=${PATINA_VPN:-1}", script)
        build = script.index("build --locked --release -p iptv-tunnel")
        bundle = script.index('"${bundle[@]}" --runtime')
        self.assertLess(script.index("export PATINA_VPN=${PATINA_VPN:-1}"), build)
        self.assertLess(build, bundle)
        self.assertLess(bundle, script.index("check-macos-engine.py"))
        self.assertLess(script.index("check-macos-engine.py"), script.index("codesign --verify --deep --strict"))
        self.assertIn("--engine", script)

    def test_the_dmg_check_fails_a_package_without_the_engine(self):
        script = (ROOT / "tools/ci/package-macos.sh").read_text()
        self.assertIn('check-macos-engine.py "$app"', script)
        self.assertLess(script.index("check-macos-engine.py"), script.index('codesign --verify --deep --strict "$app"'))

    def test_the_bundler_signs_the_engine_with_the_other_dylibs_before_the_app(self):
        text = (ROOT / "tools/bundle-macos.py").read_text()
        self.assertIn('ENGINE_NAME = "libiptv_tunnel.dylib"', text)
        self.assertIn("copies[str(engine)] = dest", text)
        self.assertLess(text.index("copies[str(engine)] = dest"), text.index('run("codesign", "--force", "--sign", "-", dest)'))
        self.assertLess(text.index('run("codesign", "--force", "--sign", "-", dest)'), text.index('run("codesign", "--force", "--sign", "-", app)'))

    def test_notarization_signs_every_dylib_inside_out_with_the_hardened_runtime(self):
        script = (ROOT / "tools/ci/notarize-macos.sh").read_text()
        self.assertIn("-name '*.dylib'", script)
        self.assertLess(script.index("-name '*.dylib'"), script.index('codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$app"'))

    def test_package_windows_builds_and_stages_the_dll_beside_the_executable(self):
        script = (ROOT / "tools/package-windows.ps1").read_text()
        self.assertIn("if (!$env:PATINA_VPN) { $env:PATINA_VPN = '1' }", script)
        build = script.index("cargo build --locked --release -p iptv-tunnel")
        self.assertLess(build, script.index("'release/iptv_tunnel.dll'"))
        self.assertLess(script.index("'release/iptv_tunnel.dll'"), script.index("windows-notices.py"))
        self.assertIn("-Destination $stage", script[script.index("'release/iptv_tunnel.dll'"):][:120])
        # BoringSSL's CMake build must not pick the newest Visual Studio generator
        # ("Visual Studio 18 2026"), which the runner's CMake lacks (run 50224409259).
        generator = script.index("$env:CMAKE_GENERATOR = 'Ninja'")
        self.assertLess(generator, build)
        self.assertLess(build, script.index("Remove-Item Env:CMAKE_GENERATOR"))

    def test_windows_builds_pick_ninja_for_boringssl_before_any_cargo_run(self):
        script = (ROOT / "tools/build-windows.ps1").read_text()
        generator = script.index("$env:CMAKE_GENERATOR = 'Ninja'")
        self.assertIn("Get-Command ninja", script[generator - 160:generator])
        self.assertLess(generator, script.index("& cargo"))

    def test_the_windows_package_check_loads_the_installed_engine(self):
        script = (ROOT / "tools/ci/check-windows-package.ps1").read_text()
        for needle in ("iptv_tunnel.dll", "native-crypto/BoringSSL-LICENSE.txt", "native-crypto/AWS-LC-LICENSE.txt",
                       "patina_tunnel_v1", "LoadLibraryExW", "0x1000 | 0x100", "Unexpected VPN engine"):
            self.assertIn(needle, script)
        self.assertLess(script.index("PatinaEngineProbe]::Probe"), script.index("$app = Start-Process"))

    def test_notices_are_required_for_every_platform_engine(self):
        check = ROOT / "tools/ci/check-notices.py"
        base = ("THIRD-PARTY.html", "components.json", "NSH-RUNNERS.html", "runner-components.json", "NOTICE-pyatv.md")
        env = {k: v for k, v in os.environ.items() if k != "PATINA_VPN"}
        for library in ("libiptv_tunnel.so", "libiptv_tunnel.dylib", "iptv_tunnel.dll"):
            with self.subTest(library=library), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                for name in base:
                    path = root / "notices" / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("synthetic\n")
                clean = subprocess.run([sys.executable, str(check), str(root)], env=env, capture_output=True, text=True)
                self.assertEqual(clean.returncode, 0, clean.stderr)
                (root / "Contents/Frameworks").mkdir(parents=True)
                (root / "Contents/Frameworks" / library).write_bytes(b"synthetic")
                missing = subprocess.run([sys.executable, str(check), str(root)], env=env, capture_output=True, text=True)
                self.assertNotEqual(missing.returncode, 0)
                self.assertIn("BoringSSL-LICENSE.txt", missing.stderr)

    def test_engine_dependencies_are_declared_for_every_release_platform(self):
        import tomllib
        manifest = tomllib.loads((ROOT / "crates/iptv-tunnel/Cargo.toml").read_text())
        engine_tables = [cfg for cfg, table in manifest["target"].items() if "meow-proxy" in table.get("dependencies", {})]
        self.assertEqual(len(engine_tables), 1)
        for platform in ('target_os = "android"', 'target_os = "linux"', 'target_os = "macos"', "windows"):
            self.assertIn(platform, engine_tables[0])
        app = tomllib.loads((ROOT / "crates/iptv-app/Cargo.toml").read_text())
        loaders = [cfg for cfg, table in app["target"].items() if "libloading" in table.get("dependencies", {})]
        self.assertEqual(len(loaders), 1)
        for platform in ('target_os = "android"', 'target_os = "linux"', 'target_os = "macos"', "windows"):
            self.assertIn(platform, loaders[0])


if __name__ == "__main__":
    unittest.main()
