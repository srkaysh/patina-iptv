#!/usr/bin/env python3
"""Regression for runner browsers carrying private copies of system SONAMEs."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("notices", Path(__file__).with_name("linux-native-notices.py"))
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)


class Owners(unittest.TestCase):
    def test_private_browser_copies_do_not_own_system_vulkan(self):
        result = notices.installed_owners("""google-chrome-stable: /opt/google/chrome/libvulkan.so.1
microsoft-edge-stable: /opt/microsoft/msedge/libvulkan.so.1
libvulkan1:amd64: /usr/lib/x86_64-linux-gnu/libvulkan.so.1
libvulkan1:i386: /usr/lib/i386-linux-gnu/libvulkan.so.1
""", "amd64")
        self.assertEqual(result, {"libvulkan1:amd64"})

    def test_merged_usr_and_diversions(self):
        self.assertEqual(notices.installed_owners("""libsynthetic1:amd64: /lib/x86_64-linux-gnu/libsynthetic.so.1
diversion by synthetic: /usr/lib/x86_64-linux-gnu/libsynthetic.so.1
local diversion from: /usr/lib/x86_64-linux-gnu/libsynthetic.so.1
""", "amd64"), {"libsynthetic1:amd64"})

    def test_private_only_and_ambiguous_candidates_fail_closed(self):
        with self.assertRaisesRegex(SystemExit, "no installed system package"):
            notices.select_owner("private: /opt/example/libexample.so", "amd64", "libexample.so")
        with self.assertRaisesRegex(SystemExit, "ambiguous"):
            notices.select_owner("first: /usr/lib/one/libexample.so\nsecond: /usr/lib/two/libexample.so", "amd64", "libexample.so")

    def test_real_ambiguity_is_preserved_for_caller_to_reject(self):
        self.assertEqual(notices.installed_owners("""first: /usr/lib/one/libexample.so
second: /usr/lib/two/libexample.so
private: /usr/library/libexample.so
""", "amd64"), {"first", "second"})


class UpgradeSet(unittest.TestCase):
    def test_whole_installed_source_packages_are_upgraded_together(self):
        listing = "\n".join([
            "ii \tlibsynthetic1:amd64\tsynthetic",
            "ii \tlibsynthetic-dev:amd64\tsynthetic",
            "ii \tlibsynthetic1:i386\tsynthetic",
            "rc \tlibsynthetic0:amd64\tsynthetic",
            "un \tsynthetic-doc\tsynthetic",
            "ii \tunrelated1:amd64\tunrelated",
            "malformed line",
        ])
        self.assertEqual(notices.source_siblings(listing, {"synthetic"}),
                         ["libsynthetic-dev:amd64", "libsynthetic1:amd64", "libsynthetic1:i386"])
        self.assertEqual(notices.source_siblings(listing, set()), [])

    def test_packaging_upgrades_before_recording_the_bundle(self):
        script = (Path(__file__).with_name("package-linux.sh")).read_text()
        refresh = script.index("linux-native-notices.py --packages")
        self.assertLess(script.index("\ndeploy_appdir\n"), refresh)
        self.assertLess(refresh, script.index('linux-native-notices.py "$appdir" "$VERSION"'))
        self.assertIn("PATINA_APT_INSTALL_OPTIONS=--no-remove", script)
        self.assertIn("apt-install.sh", script)


class PinnedRuntime(unittest.TestCase):
    def test_runtime_library_is_left_to_its_own_notices(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "runtime.json").write_text(json.dumps({"library": "libmpv.so.2"}))
            self.assertEqual(notices.runtime_libraries(directory), {"libmpv.so.2"})
        self.assertEqual(notices.runtime_libraries(None), set())


class LinuxVpnPackaging(unittest.TestCase):
    def test_package_linux_bundles_iptv_tunnel_after_discovering_single_executable(self):
        script = (Path(__file__).with_name("package-linux.sh")).read_text()
        self.assertIn("export PATINA_VPN=${PATINA_VPN:-1}", script)
        self.assertLess(script.index("export PATINA_VPN=${PATINA_VPN:-1}"),
                        script.index('"$NSH" package --target linux'))
        self.assertLess(script.index("exe=${executables[0]}"),
                        script.index('build --locked --release -p iptv-tunnel'))
        self.assertLess(script.index('install -m 644 "${CARGO_TARGET_DIR:-target}/release/libiptv_tunnel.so" "$native/libiptv_tunnel.so"'),
                        script.index('check-notices.py "$native"'))

    def test_check_linux_packages_verifies_bundled_tunnel_library(self):
        script = (Path(__file__).with_name("check-linux-packages.sh")).read_text()
        self.assertIn("/opt/patina/libiptv_tunnel.so", script)
        self.assertIn("opt/patina/libiptv_tunnel.so", script)
        self.assertIn("target/Patina.AppDir/usr/bin/libiptv_tunnel.so", script)

    def test_check_notices_requires_tunnel_crypto_notices_when_vpn_is_bundled(self):
        import os
        import subprocess
        import sys
        import tempfile

        check = Path(__file__).with_name("check-notices.py")
        base_notices = ("THIRD-PARTY.html", "components.json", "NSH-RUNNERS.html",
                        "runner-components.json", "NOTICE-pyatv.md")
        vpn_notices = ("native-crypto/BoringSSL-LICENSE.txt",
                       "native-crypto/AWS-LC-LICENSE.txt")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for rel in base_notices:
                path = root / "notices" / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("synthetic\n")

            env_off = {k: v for k, v in os.environ.items() if k != "PATINA_VPN"}
            ok = subprocess.run([sys.executable, str(check), str(root)],
                                env=env_off, capture_output=True, text=True)
            self.assertEqual(ok.returncode, 0, ok.stderr)

            # With PATINA_VPN=1, missing BoringSSL/AWS-LC notices must fail.
            env_on = dict(env_off, PATINA_VPN="1")
            fail_env = subprocess.run([sys.executable, str(check), str(root)],
                                      env=env_on, capture_output=True, text=True)
            self.assertNotEqual(fail_env.returncode, 0)
            self.assertIn("BoringSSL-LICENSE.txt", fail_env.stderr)

            # With libiptv_tunnel.so present, missing notices fail even with PATINA_VPN=0.
            (root / "libiptv_tunnel.so").write_bytes(b"\x7fELFsynthetic")
            for env in (env_off, dict(env_off, PATINA_VPN="0")):
                fail_lib = subprocess.run([sys.executable, str(check), str(root)],
                                          env=env, capture_output=True, text=True)
                self.assertNotEqual(fail_lib.returncode, 0)
                self.assertIn("BoringSSL-LICENSE.txt", fail_lib.stderr)

            # Adding only BoringSSL still fails when AWS-LC is missing or empty.
            boring = root / "notices" / vpn_notices[0]
            boring.parent.mkdir(parents=True, exist_ok=True)
            boring.write_text("synthetic license\n")
            aws = root / "notices" / vpn_notices[1]
            for write_empty in (False, True):
                if write_empty:
                    aws.write_text("")
                fail_aws = subprocess.run([sys.executable, str(check), str(root)],
                                          env=env_on, capture_output=True, text=True)
                self.assertNotEqual(fail_aws.returncode, 0)
                self.assertIn("AWS-LC-LICENSE.txt", fail_aws.stderr)

            # Adding both non-empty crypto notices makes the check pass.
            aws.write_text("synthetic license\n")
            ok_vpn = subprocess.run([sys.executable, str(check), str(root)],
                                    env=env_on, capture_output=True, text=True)
            self.assertEqual(ok_vpn.returncode, 0, ok_vpn.stderr)


unittest.main()
