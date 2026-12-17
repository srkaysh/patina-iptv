#!/usr/bin/env python3
"""Exercise the real smoke wait against synthetic ActivityManager observations."""
import json
import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
SOURCE = (ROOT / "tools/ci/android-smoke.sh").read_text()
LIFECYCLE = re.search(r"(?ms)^device_time\(\) \{\n.*?^wait_destroyed\(\) \{\n.*?^\}", SOURCE)
BACKGROUND = re.search(r'(?ms)^step "background and resume"\n(.*?)^echo "  ok: activity stopped"', SOURCE)
FAILURE = re.search(r"(?ms)^stall_wait=.*?^fail\(\) \{\n.*?^\}", SOURCE)
if LIFECYCLE is None or BACKGROUND is None or FAILURE is None:
    raise RuntimeError("Android smoke must expose its lifecycle waits and background journey")

# A synthetic adb: records every call in order, answers the device clock from
# clock.json and each events-buffer read from the next entry of events.json.
MOCK = '''import json, os, pathlib, sys
root = pathlib.Path(os.environ["LIFECYCLE_CASE"])
args = sys.argv[1:]
calls = root / "calls.json"
history = json.loads(calls.read_text()) if calls.exists() else []
history.append(args)
calls.write_text(json.dumps(history))
if args[:2] == ["shell", "date"]:
    response = json.loads((root / "clock.json").read_text())
elif args[:1] == ["logcat"]:
    responses = json.loads((root / "events.json").read_text())
    reads = sum(1 for call in history if call[:1] == ["logcat"])
    response = responses[min(reads, len(responses)) - 1]
else:
    response = {"text": ""}
print(response["text"])
raise SystemExit(response.get("code", 0))
'''


UI_SPEC = importlib.util.spec_from_file_location("android_ui_snapshot", ROOT / "tools/ci/android/ui-snapshot.py")
UI = importlib.util.module_from_spec(UI_SPEC)
UI_SPEC.loader.exec_module(UI)


class FavoritesAccessibility(unittest.TestCase):
    def tree(self, *nodes):
        root = ET.Element("hierarchy")
        for attributes in nodes:
            ET.SubElement(root, "node", attributes)
        return root

    def test_counts_accept_native_text_and_labels_without_double_counting(self):
        tree = self.tree({"text": "Favorites · Generated group · 2 of 3"},
                         {"content-desc": "Favorites · Generated group · 2 of 3"})
        self.assertEqual(UI.favorites_count(tree), (2, 3))
        self.assertEqual(UI.favorites_count(self.tree({"text": "Favorites · Generated · 0 of 3"})), (0, 3))

    def test_missing_conflicting_or_invalid_counts_fail_closed(self):
        for tree in (self.tree(),
                     self.tree({"text": "Favorites · Generated · 4 of 3"}),
                     self.tree({"text": "Favorites · Generated · 1 of 3"},
                               {"text": "Favorites · Other generated · 0 of 2"})):
            with self.assertRaises(ValueError):
                UI.favorites_count(tree)

    def test_menu_navigation_observes_actual_selected_item(self):
        tree = self.tree({"content-desc": "Manage favorites…", "selected": "false"},
                         {"content-desc": "Generated action", "selected": "true"})
        self.assertFalse(UI.selected(tree, "Manage favorites…"))
        tree[0].set("selected", "true")
        tree[1].set("selected", "false")
        self.assertTrue(UI.selected(tree, "Manage favorites…"))

    def test_context_absence_observes_text_and_labels_and_requires_a_snapshot(self):
        self.assertFalse(UI.absent(self.tree(), "More options"))
        self.assertFalse(UI.absent(self.tree({"text": "More options"}), "More options"))
        self.assertFalse(UI.absent(self.tree({"content-desc": "Channel options…"}), "Channel options…"))
        self.assertTrue(UI.absent(self.tree({"text": "Generated guide channel"}), "More options"))

    def test_selection_and_editor_observations_fail_closed_until_ready(self):
        for tree in (self.tree(), self.tree({"selected": "true", "content-desc": "Generated one"},
                                          {"selected": "true", "content-desc": "Generated two"})):
            with self.assertRaises(ValueError):
                UI.selected_label(tree)
        self.assertEqual(UI.selected_label(self.tree({"selected": "true", "content-desc": "Search"})), "Search")
        self.assertFalse(UI.editor_closed(self.tree()))
        self.assertFalse(UI.editor_closed(self.tree({"text": "Favorites · Generated · 0 of 3"})))
        self.assertFalse(UI.editor_closed(self.tree({"text": UI.CONFIRMATION})))
        self.assertTrue(UI.editor_closed(self.tree({"text": "Generated guide channel"})))

    def test_touch_uses_enabled_button_bounds_not_its_child_text(self):
        tree = self.tree({"content-desc": "Cancel", "clickable": "true", "enabled": "true", "bounds": "[40,80][240,180]"},
                         {"text": "Cancel", "clickable": "false", "enabled": "true", "bounds": "[80,100][160,160]"})
        self.assertEqual(UI.button_center(tree, "Cancel"), (140, 130))

    def test_ambiguous_disabled_or_invalid_touch_targets_fail_closed(self):
        button = {"content-desc": "Remove all", "clickable": "true", "enabled": "true", "bounds": "[10,20][110,120]"}
        for tree in (self.tree(), self.tree(button, dict(button, bounds="[10,140][110,240]")),
                     self.tree(dict(button, enabled="false")),
                     self.tree(dict(button, bounds="[-10,20][0,120]")),
                     self.tree(dict(button, bounds="[10,20][10,120]"))):
            with self.assertRaises(ValueError):
                UI.button_center(tree, "Remove all")

    def test_covered_toolbar_touch_keeps_its_pre_modal_measured_point(self):
        before = self.tree({"content-desc": "Add all", "clickable": "true", "enabled": "true", "bounds": "[40,30][240,90]"})
        modal = self.tree({"text": UI.CONFIRMATION},
                          {"content-desc": "Cancel", "clickable": "true", "bounds": "[40,140][240,200]"},
                          {"content-desc": "Remove all", "clickable": "true", "bounds": "[40,220][240,280]"})
        self.assertEqual(UI.covered_button_center(before, modal, "Add all"), (140, 60))
        for invalid in (self.tree(), self.tree({"text": UI.CONFIRMATION},
                        {"content-desc": "Cancel", "clickable": "true", "bounds": "[40,30][240,90]"})):
            with self.assertRaises(ValueError):
                UI.covered_button_center(before, invalid, "Add all")

    def test_confirmation_is_distinct_from_toolbar_remove_all(self):
        self.assertFalse(UI.confirmation_open(self.tree({"content-desc": "Remove all"})))
        self.assertTrue(UI.confirmation_open(self.tree({"text": UI.CONFIRMATION})))


class FavoritesObservationWait(unittest.TestCase):
    def run_menu_pick(self, observations, wanted):
        with tempfile.TemporaryDirectory(prefix="patina-menu-pick-") as temporary:
            root = Path(temporary)
            for index, label in enumerate(observations, 1):
                tree = ET.Element("hierarchy")
                ET.SubElement(tree, "node", {"selected": "true", "content-desc": label})
                ET.ElementTree(tree).write(root / f"{index}.xml")
            functions = "\n".join(re.search(rf"(?ms)^{name}\(\) \{{\n.*?^\}}", SOURCE)[0]
                                  for name in ("ui_wait", "ui_selected_changed", "ui_pick_menu_item"))
            script = r'''
ui_probe=$UI_PROBE
ui_xml=$UI_CASE/current.xml
samples=0
python3() { "$UI_PYTHON" "$@"; }
ui_dump() {
  samples=$((samples + 1))
  observed=$samples
  [ "$observed" -le "$UI_OBSERVATIONS" ] || observed=$UI_OBSERVATIONS
  cp "$UI_CASE/$observed.xml" "$ui_xml"
}
keys() { printf '%s\n' "$*" >> "$UI_CASE/keys.txt"; }
pause() { :; }
fail() { echo "$* samples=$samples" >&2; exit 1; }
cp "$UI_CASE/1.xml" "$ui_xml"
''' + functions + '\nui_pick_menu_item "$UI_WANTED"\n'
            result = subprocess.run(["bash", "-c", script], capture_output=True, text=True,
                                    env=dict(os.environ, UI_CASE=str(root), UI_PYTHON=sys.executable,
                                             UI_PROBE=str(ROOT / "tools/ci/android/ui-snapshot.py"),
                                             UI_OBSERVATIONS=str(len(observations)), UI_WANTED=wanted), timeout=15)
            return result, (root / "keys.txt").read_text().splitlines()

    def test_compact_more_waits_for_a_changed_selection_before_selecting(self):
        result, actions = self.run_menu_pick(["Add to favorites", "Add to favorites", "More options"], "More options")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(actions, ["KEYCODE_DPAD_DOWN", "KEYCODE_DPAD_CENTER"])

    def test_advanced_menu_walk_uses_actual_labels_and_selects_once(self):
        result, actions = self.run_menu_pick(["Search", "Generated action", "Manage favorites…"], "Manage favorites…")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(actions, ["KEYCODE_DPAD_DOWN", "KEYCODE_DPAD_DOWN", "KEYCODE_DPAD_CENTER"])

    def test_stuck_compact_menu_does_not_replay_down_or_select(self):
        result, actions = self.run_menu_pick(["Add to favorites"], "More options")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("samples=6", result.stderr)
        self.assertEqual(actions, ["KEYCODE_DPAD_DOWN"])

    def run_menu_wait(self, observations):
        with tempfile.TemporaryDirectory(prefix="patina-ui-wait-") as temporary:
            root = Path(temporary)
            for index, label in enumerate(observations, 1):
                tree = ET.Element("hierarchy")
                ET.SubElement(tree, "node", {"selected": "true", "content-desc": label})
                ET.ElementTree(tree).write(root / f"{index}.xml")
            wait = re.search(r"(?ms)^ui_wait\(\) \{\n.*?^\}", SOURCE)[0]
            selected = re.search(r"(?ms)^ui_selected_changed\(\) \{\n.*?^\}", SOURCE)[0]
            script = r'''
ui_probe=$UI_PROBE
ui_xml=$UI_CASE/current.xml
samples=0
actions=0
python3() { "$UI_PYTHON" "$@"; }
ui_dump() {
  samples=$((samples + 1))
  observed=$samples
  [ "$observed" -le "$UI_OBSERVATIONS" ] || observed=$UI_OBSERVATIONS
  cp "$UI_CASE/$observed.xml" "$ui_xml"
}
keys() { actions=$((actions + 1)); }
pause() { :; }
fail() { echo "$* samples=$samples actions=$actions" >&2; exit 1; }
''' + wait + "\n" + selected + r'''
keys KEYCODE_DPAD_DOWN
ui_wait "selection transition" ui_selected_changed Search
printf '%s %s %s' "$samples" "$actions" "$menu_selection"
'''
            return subprocess.run(["bash", "-c", script], capture_output=True, text=True,
                                  env=dict(os.environ, UI_CASE=str(root), UI_PYTHON=sys.executable,
                                           UI_PROBE=str(ROOT / "tools/ci/android/ui-snapshot.py"),
                                           UI_OBSERVATIONS=str(len(observations))), timeout=15)

    def test_stale_selection_is_observed_again_without_replaying_down(self):
        result = self.run_menu_wait(["Search", "Search", "Manage favorites…"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "3 1 Manage favorites…")

    def test_unchanged_selection_stops_after_bounded_observations(self):
        result = self.run_menu_wait(["Search"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("samples=6 actions=1", result.stderr)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Android smoke uses a Unix host")
class FailureEvidence(unittest.TestCase):
    def run_fail(self, silent_probes, stall_wait):
        with tempfile.TemporaryDirectory(prefix="patina-failure-") as temporary:
            root = Path(temporary)
            script = '''
pkg=com.synthetic.patina
port=8089
out=$FAILURE_CASE
phase="generated step"
adb() {
  printf '%s|%s\\n' "$phase" "$*" >> "$out/calls.txt"
  case "$*" in
    "shell cat /proc/uptime /proc/loadavg")
      # The probe runs in a command substitution, so count its calls on disk.
      [ "$(grep -c 'proc/uptime' "$out/calls.txt")" -gt "$SILENT_PROBES" ] || return 124
      echo "generated uptime" ;;
  esac
}
# Host tools are not under test.
top() { :; }
ps() { :; }
pgrep() { return 1; }
ss() { :; }
curl() { echo "generated fetch failure" >&2; return 7; }
pause() { sleep 0.05; }
mark() { echo "$phase|mark" >> "$out/calls.txt"; }
''' + FAILURE[0] + '''
stall_wait=$STALL_WAIT
fail "generated failure"
'''
            result = subprocess.run(
                [shutil.which("bash"), "-euo", "pipefail", "-c", script], text=True,
                capture_output=True, check=False, timeout=30,
                env=dict(os.environ, FAILURE_CASE=str(root), SILENT_PROBES=str(silent_probes),
                         STALL_WAIT=str(stall_wait)),
            )
            calls = [line.split("|", 1) for line in (root / "calls.txt").read_text().splitlines()]
            return result, calls, (root / "host-at-failure.log").read_text()

    def test_recovered_guest_is_read_before_logcat_is_cleared_and_still_fails(self):
        result, calls, host = self.run_fail(silent_probes=2, stall_wait=60)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("FAIL: generated failure", result.stderr)
        self.assertIn("guest answering", result.stderr)
        self.assertEqual(host.count("no guest answer"), 2)
        self.assertIn("generated uptime", host)
        # The fixture server's liveness is read from the host, with the guest silent or not.
        self.assertIn("-- mock server, port 8089\nprocess: none", host)
        self.assertIn("host fetch of the playlist failed: 7", host)
        # An answering guest is asked whether it reaches the server, after the logcat read.
        probe = [i for i, (phase, command) in enumerate(calls) if "nc -w 3 10.0.2.2 8089" in command]
        self.assertEqual(len(probe), 1, calls)
        self.assertEqual(calls[probe[0]][0], "failure evidence")
        commands = [command for _, command in calls]
        # The host and the emulator console are read before waiting on the guest.
        self.assertLess(commands.index("emu avd status"),
                        commands.index("shell cat /proc/uptime /proc/loadavg"))
        logcat = next(i for i, command in enumerate(commands) if command.startswith("logcat -d -b main"))
        self.assertEqual(calls[logcat][0], "failure evidence")
        self.assertLess(logcat, commands.index("mark"))
        self.assertEqual(calls[commands.index("mark")][0], "failure diagnostics")

    def test_silent_guest_wait_is_bounded_and_skips_the_long_captures(self):
        result, calls, host = self.run_fail(silent_probes=100000, stall_wait=1)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("guest silent", result.stderr)
        self.assertIn("after waiting, guest silent", host)
        self.assertNotIn("failure evidence", [phase for phase, _ in calls])
        self.assertFalse([command for _, command in calls if "nc -w 3" in command], "probed a silent guest")
        self.assertIn("-- mock server, port 8089", host)
        # The short captures are still attempted.
        self.assertIn(["failure diagnostics", "exec-out screencap -p"], calls)
        self.assertIn(["failure diagnostics", "mark"], calls)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Android smoke uses a Unix host")
class Lifecycle(unittest.TestCase):
    ACT = "com.synthetic.patina/com.synthetic.host.TvActivity"
    CLOCK = "1764638001.500000000"
    DATE = ["shell", "date", "+%s.%N"]

    @staticmethod
    def event(time, tag="wm_on_stop_called", activity="com.synthetic.host.TvActivity"):
        # `logcat -v epoch`: seconds since the epoch, as `date +%s.%N` reads them.
        return f"  {time}  4253  4253 I {tag}: [166947740,{activity},STOP_ACTIVITY_ITEM,42]"

    def run_lifecycle(self, body, events, clock=None, act=ACT):
        """Runs the smoke's lifecycle helpers, then `body`, against a mock adb.

        `events` holds the events buffer at each successive read; the last one
        repeats. Every adb call and remote key is recorded in order.
        """
        with tempfile.TemporaryDirectory(prefix="patina-lifecycle-") as temporary:
            root = Path(temporary)
            (root / "events.json").write_text(json.dumps(events))
            (root / "clock.json").write_text(json.dumps(clock or {"text": self.CLOCK + "\r"}))
            (root / "adb.py").write_text(MOCK)
            script = f'''
pkg=com.synthetic.patina
act={act}
out=$LIFECYCLE_CASE
adb() {{ "$LIFECYCLE_PYTHON" "$LIFECYCLE_CASE/adb.py" "$@"; }}
keys() {{ "$LIFECYCLE_PYTHON" "$LIFECYCLE_CASE/adb.py" keys "$@"; }}
pause() {{ :; }}
mark() {{ :; }}
fail() {{ echo "$*" >&2; exit 1; }}
''' + LIFECYCLE[0] + "\n" + body
            result = subprocess.run(
                [shutil.which("bash"), "-euo", "pipefail", "-c", script], text=True,
                capture_output=True, check=False, timeout=60,
                env=dict(os.environ, LIFECYCLE_CASE=str(root), LIFECYCLE_PYTHON=sys.executable),
            )
            calls_file = root / "calls.json"
            calls = json.loads(calls_file.read_text()) if calls_file.exists() else []
            for call in calls:
                self.assertNotIn("dumpsys", call, "lifecycle waits must not take WindowManagerGlobalLock (#445)")
                if call[:1] == ["logcat"]:
                    self.assertEqual(call[:6], ["logcat", "-b", "events", "-d", "-v", "epoch"])
            return result, calls

    @staticmethod
    def reads(calls):
        return sum(1 for call in calls if call[:1] == ["logcat"])

    def test_background_reads_the_clock_before_home_and_waits_for_a_later_stop(self):
        result, calls = self.run_lifecycle(BACKGROUND[1], [
            {"text": self.event("1764637900.000")},  # an earlier journey's stop
            {"text": self.event("1764637900.000") + "\n" + self.event("1764638002.100")},
        ])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls[:2], [self.DATE, ["keys", "KEYCODE_HOME"]])
        self.assertEqual(calls[2:], [["logcat", "-b", "events", "-d", "-v", "epoch",
                                      "-s", "wm_on_stop_called:I", "*:S"]] * 2)

    def test_an_evicted_earlier_stop_cannot_hide_the_new_one(self):
        # Before Home the buffer held one earlier stop; the ring has since dropped
        # it. A count compared with the one before Home would still read one.
        result, calls = self.run_lifecycle(f"wait_stopped {self.CLOCK} 20", [
            {"text": self.event("1764638002.100")},
        ])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.reads(calls), 1)

    def test_only_this_activitys_stop_after_the_clock_reading_counts(self):
        result, calls = self.run_lifecycle(f"wait_stopped {self.CLOCK} 3", [{"text": "\n".join([
            "--------- beginning of events",
            self.event("1764637999.999"),
            self.event("1764638001.500"),  # the reading's own millisecond: before Home
            self.event("1764638002.000", activity="com.synthetic.host.TvActivityOther"),
            self.event("1764638002.000", activity="com.synthetic.launcher.LauncherActivity"),
            self.event("1764638002.000", tag="wm_on_destroy_called"),
        ])}])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("activity did not stop and flush its queued writes", result.stderr)
        self.assertEqual(self.reads(calls), 3)

    def test_short_activity_class_name_resolves_against_package(self):
        result, _ = self.run_lifecycle(f"wait_stopped {self.CLOCK} 5", [
            {"text": self.event("1764638002.100", activity="com.synthetic.patina.TvActivity")},
        ], act="com.synthetic.patina/.TvActivity")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_existing_poll_limits(self):
        for body, reads, message in (
            (f"wait_stopped {self.CLOCK} 20", 20, "did not stop"),
            (f"wait_stopped {self.CLOCK}", 40, "did not stop"),
            (BACKGROUND[1], 20, "did not stop"),
            (f"wait_destroyed {self.CLOCK}", 60, "was not destroyed"),
        ):
            with self.subTest(body=body.splitlines()[0]):
                result, calls = self.run_lifecycle(body, [{"text": ""}])
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertEqual(self.reads(calls), reads)

    def test_destroy_waits_for_its_own_event(self):
        result, calls = self.run_lifecycle(f"wait_destroyed {self.CLOCK}", [
            {"text": self.event("1764638002.000")},
            {"text": self.event("1764638002.000") + "\n"
             + self.event("1764638002.300", tag="wm_on_destroy_called")},
        ])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.reads(calls), 2)
        self.assertEqual(calls[0][-2:], ["wm_on_destroy_called:I", "*:S"])

    def test_unreadable_events_fail_without_acknowledging(self):
        result, calls = self.run_lifecycle(f"wait_stopped {self.CLOCK} 20", [
            {"text": self.event("1764638002.100"), "code": 7},
        ])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot read activity lifecycle events", result.stderr)
        self.assertEqual(self.reads(calls), 1)

    def test_unreadable_clock_fails_before_home(self):
        for clock in ({"text": self.CLOCK, "code": 7}, {"text": "%s.%N"}, {"text": ""}):
            with self.subTest(clock=clock):
                result, calls = self.run_lifecycle(BACKGROUND[1], [{"text": ""}], clock=clock)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("cannot read the device clock", result.stderr)
                self.assertEqual(calls, [self.DATE])

    def test_every_home_is_timed_and_awaited_by_its_event(self):
        lines = SOURCE.splitlines()
        homes = [index for index, line in enumerate(lines) if line.strip() == "keys KEYCODE_HOME"]
        self.assertEqual(len(homes), 4)
        for index in homes:
            self.assertRegex(lines[index - 1], r'^home_time=\$\(device_time\) \|\| fail ')
            self.assertRegex(lines[index + 1], r'^wait_(stopped|destroyed) "\$home_time"( [0-9]+)?$')

    def test_dumpsys_runs_only_once_the_smoke_has_failed(self):
        # #445: `dumpsys activity` waits on, then holds, WindowManagerGlobalLock
        # for as long as a busy Home transition does. Failure diagnostics only.
        function = None
        offenders = []
        for number, line in enumerate(SOURCE.splitlines(), 1):
            opened = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)\(\) \{", line)
            if opened:
                function = opened[1]
            if "dumpsys" in line and not line.lstrip().startswith("#") \
                    and function not in ("fail", "guest_evidence"):
                offenders.append((number, function, line.strip()))
            if (opened and line.rstrip().endswith("}")) or line == "}":
                function = None
        self.assertEqual(offenders, [])


if __name__ == "__main__":
    unittest.main()
