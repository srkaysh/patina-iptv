#!/usr/bin/env python3
"""Synthetic coverage of the Android smoke's wait on a refresh, its network-event filter and the emulator's display.

The functions are cut out of tools/ci/android-smoke.sh and run in a shell whose
log, clock and sleep are stubs, so each case is decided by the log it is given:
no real waiting, no timing assertion.
"""
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SMOKE = (ROOT / "tools/ci/android-smoke.sh").read_text(encoding="utf-8")

OUTCOME = "iptv data: refreshed ImportCounts"
REFUSAL = "iptv data: refresh failed|import failed"
NETWORK_FAILURE = ("12-17 21:29:21.368  4009  4079 W nsh     : iptv_runtime::data::library: "
                   "iptv data: refresh failed (ImportFailure { kind: Network, input: None }); the stored data stays")
REFRESHED = ("12-17 21:29:21.368  4009  4079 I nsh     : iptv_runtime::data::library: "
             "iptv data: refreshed ImportCounts { channels: 300, groups: 24, movies: 0, series: 0 }")


def function(name):
    match = re.search(rf"^{name}\(\) \{{\n.*?^\}}\n", SMOKE, re.S | re.M)
    assert match, f"{name} is not in android-smoke.sh"
    return match.group(0)


@unittest.skipUnless(os.name == "posix", "Android smoke runs on Linux/macOS")
class ExpectUnless(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)

    def run_wait(self, log, limit=3, appears_at=None):
        """Run expect_unless on `log`; `appears_at` appends REFRESHED at that many sleeps."""
        (self.root / "app.log").write_text(log, encoding="utf-8")
        (self.root / "later").write_text(REFRESHED + "\n", encoding="utf-8")
        script = f'''set -uo pipefail
root={self.root}
sleeps=0
applog() {{ cat "$root/app.log"; }}
alive() {{ true; }}
# A fake clock: every sleep is one second, and nothing really waits.
pause() {{
  sleeps=$((sleeps + 1)); SECONDS=$((SECONDS + 1))
  [ "$sleeps" != "{appears_at if appears_at is not None else -1}" ] || cat "$root/later" >> "$root/app.log"
}}
fail() {{ echo "FAIL: $*"; echo "sleeps=$sleeps"; exit 1; }}
{function("expect_unless")}
SECONDS=0
expect_unless '{OUTCOME}' {limit} '{REFUSAL}'
echo "sleeps=$sleeps"
'''
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, timeout=30, check=False)

    def test_the_outcome_passes_without_sleeping(self):
        result = self.run_wait(REFRESHED + "\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("sleeps=0", result.stdout)

    def test_a_refusal_ends_the_wait_at_once_and_names_the_cause(self):
        result = self.run_wait(NETWORK_FAILURE + "\n", limit=180)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("can no longer come", result.stdout)
        self.assertIn("kind: Network", result.stdout)
        self.assertIn("sleeps=0", result.stdout, "the wait went on after the refusal")

    def test_the_outcome_that_arrives_later_passes(self):
        result = self.run_wait("12-17 21:29:19.930  4009  4079 I nsh     : iptv data: Refresh of source 1 (M3u)\n",
                               limit=180, appears_at=3)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("sleeps=3", result.stdout)

    def test_a_log_with_neither_runs_out_the_limit_and_says_so(self):
        result = self.run_wait("12-17 21:29:19.930  4009  4079 I nsh     : iptv data: Refresh of source 1 (M3u)\n",
                               limit=3)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"no '{OUTCOME}' within 3s", result.stdout)

    def test_the_outcome_wins_when_the_log_holds_both(self):
        result = self.run_wait(NETWORK_FAILURE + "\n" + REFRESHED + "\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


@unittest.skipUnless(os.name == "posix", "Android smoke runs on Linux/macOS")
class NetworkEvents(unittest.TestCase):
    """The filter keeps the Wi-Fi drop of #1182 and leaves the log's other lines out."""

    def kept(self, line):
        pattern = re.search(r"^net_pattern='(.*)'$", SMOKE, re.M)
        self.assertIsNotNone(pattern, "net_pattern is not in android-smoke.sh")
        return subprocess.run(["grep", "-E", pattern.group(1)], input=line + "\n", text=True,
                              capture_output=True, check=False).returncode == 0

    def test_a_wifi_drop_and_its_recovery_are_kept(self):
        for line in (
            "12-17 21:29:20.184  1257  1257 I wpa_supplicant: wlan0: CTRL-EVENT-BEACON-LOSS ",
            "12-17 21:29:20.203  1257  1257 I wpa_supplicant: wlan0: CTRL-EVENT-DISCONNECTED bssid=02:00:00:00:00:01 reason=4",
            "12-17 21:29:25.388  1257  1257 I wpa_supplicant: wlan0: CTRL-EVENT-CONNECTED - Connection to 02:00:00:00:00:01 completed",
            "12-17 21:29:20.948   606   944 D ConnectivityService: [100 WIFI] disconnected, was satisfying 76",
            "12-17 21:29:21.352   606   944 D ConnectivityService: Switching to new default network for: uid/pid:1000/606",
        ):
            self.assertTrue(self.kept(line), line)

    def test_unrelated_lines_are_left_out(self):
        for line in (
            "12-17 21:29:18.264   606   938 D WifiScoreCard: BSSID update SIGNAL_POLL ID: 1 SSID: \"Synthetic\"",
            "12-17 21:29:20.071  1136  1293 D IpClient/wlan0: interfaceLinkStateChanged: ifindex 16 down",
            "12-17 21:29:19.930  4009  4079 I nsh     : iptv playlists: refresh 1",
            "12-17 21:29:30.000   606   944 D ConnectivityService: [100 WIFI] validated",
        ):
            self.assertFalse(self.kept(line), line)


@unittest.skipUnless(os.name == "posix", "Android smoke runs on Linux/macOS")
class EmulatorDisplay(unittest.TestCase):
    """The tablet emulator draws a quarter of the pixels at the same layout; the TV is untouched."""

    @classmethod
    def setUpClass(cls):
        android = ROOT / "tools/ci/android"
        with patch.object(sys, "path", [str(android), *sys.path]):
            cls.config = staticmethod(runpy.run_path(str(android / "ci-emulator.py"))["avd_config"])

    def keys(self, profile):
        return dict(line.split("=", 1) for line in self.config(profile).split())

    def test_the_tablet_keeps_its_layout_in_dp_at_a_quarter_of_the_pixels(self):
        config = self.keys("pixel_tablet")
        width, height, density = (int(config[f"hw.lcd.{key}"]) for key in ("width", "height", "density"))
        # The profile's own 2560x1600 at 320 dpi, in dp.
        self.assertEqual((width * 160 // density, height * 160 // density), (2560 * 160 // 320, 1600 * 160 // 320))
        self.assertEqual(width * height * 4, 2560 * 1600)

    def test_the_tv_keeps_its_profile_size(self):
        config = self.keys("tv_1080p")
        self.assertFalse([key for key in config if key.startswith("hw.lcd.")], config)

    def test_both_profiles_keep_the_core_memory_and_disk_settings(self):
        for profile in ("pixel_tablet", "tv_1080p"):
            config = self.keys(profile)
            self.assertEqual(config["hw.cpu.ncore"], "2")
            self.assertEqual(config["hw.ramSize"], "4096M")
            self.assertEqual(config["disk.dataPartition.size"], "4096M")


if __name__ == "__main__":
    unittest.main()
