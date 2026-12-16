#!/usr/bin/env python3
"""A public release is never written to; a draft is completed and published once."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("publish-release.py")


def install_notes():
    import importlib.util

    spec = importlib.util.spec_from_file_location("publish_release", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.INSTALL_NOTES
TAG = "v9.8.7"

# A stand-in for the GitHub CLI: one release whose state lives in a file, and a
# log of every call. `fail` and `publish_during_upload` inject the awkward cases.
STUB = r'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
home = Path(os.environ["STUB_HOME"])
state_file = home / "state.json"
state = json.loads(state_file.read_text())
arguments = sys.argv[1:]
with (home / "calls.log").open("a") as log:
    log.write(json.dumps(arguments) + "\n")
if arguments[:2] == ["attestation", "verify"]:
    if state.get("fail_provenance"):
        sys.exit("synthetic missing or wrong provenance")
    if "--predicate-type" not in arguments or "https://slsa.dev/provenance/v1" not in arguments:
        sys.exit("build predicate required")
    sys.exit(0)
if arguments[:2] == ["release", "list"]:
    if state.get("fail") == "list":
        sys.exit("HTTP 502: synthetic outage")
    print(json.dumps(state.get("others", [])))
    sys.exit(0)
expected_tag = state.get("tag", "v9.8.7")
if arguments[:2] != ["release", arguments[1]] or arguments[2] != expected_tag:
    sys.exit("unexpected gh call")
action = arguments[1]
if state.get("fail") == action:
    sys.exit("HTTP 502: synthetic outage")
if action == "view":
    if state["release"] == "absent":
        sys.exit("release not found")
    print(json.dumps({"isDraft": state["release"] == "draft", "tagName": expected_tag,
                      "assets": [{"name": name} for name in state.get("assets", [])]}))
elif action == "create":
    if state["release"] != "absent" or "--draft" not in arguments or "--verify-tag" not in arguments:
        sys.exit("a release for this tag already exists")
    state["release"] = "draft"
    if "--notes-file" in arguments:
        state["notes"] = Path(arguments[arguments.index("--notes-file") + 1]).read_text()
elif action == "upload":
    if state["release"] == "absent":
        sys.exit("release not found")
    state["uploaded"] = sorted(Path(a).name for a in arguments[3:] if not a.startswith("--"))
    state["clobber"] = "--clobber" in arguments
    state["assets"] = sorted(set(state.get("assets", [])) | set(state["uploaded"]))
    if state.get("publish_during_upload"):
        state["release"] = "public"
elif action == "delete-asset":
    if state["release"] != "draft" or "--yes" not in arguments:
        sys.exit("unexpected delete")
    state["assets"].remove(arguments[3])
elif action == "edit":
    if state["release"] != "draft":
        sys.exit("unexpected edit")
    if "--notes-file" in arguments:
        state["notes"] = Path(arguments[arguments.index("--notes-file") + 1]).read_text()
    if "--draft=false" in arguments:
        state["release"] = "public"
        state["published"] = state.get("published", 0) + 1
        state["latest"] = [a for a in arguments if a.startswith("--latest")]
        state["prerelease"] = [a for a in arguments if a.startswith("--prerelease")]
state_file.write_text(json.dumps(state))
'''


class Publishing(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        self.dist = self.home / "dist"
        self.dist.mkdir()
        (self.dist / "Patina-9.8.7-android-tablet-tv.apk").write_bytes(b"synthetic package")
        (self.dist / "Patina-android.apk").write_bytes(b"synthetic package")
        (self.dist / "Patina-9.8.7-synthetic-sources.tar").write_bytes(b"synthetic sources")
        bin_directory = self.home / "bin"
        bin_directory.mkdir()
        (bin_directory / "gh").write_text(STUB)
        (bin_directory / "gh").chmod(0o755)
        self.environment = dict(os.environ, STUB_HOME=str(self.home),
                                PATH=str(bin_directory) + os.pathsep + os.environ["PATH"],
                                GH_REPO="synthetic/repo", GITHUB_SHA="a" * 40, GITHUB_REF="refs/tags/" + TAG)

    def release(self, state, **extra):
        (self.home / "state.json").write_text(json.dumps({"release": state, **extra}))
        (self.home / "calls.log").write_text("")

    def run_script(self, command):
        return subprocess.run([sys.executable, str(SCRIPT), command, str(self.dist), TAG],
                              env=self.environment, capture_output=True, text=True)

    def state(self):
        return json.loads((self.home / "state.json").read_text())

    def actions(self):
        return [call[1] for line in (self.home / "calls.log").read_text().splitlines()
                if (call := json.loads(line))[0] == "release"]

    def checksums(self):
        self.release("absent")
        self.assertEqual(self.run_script("checksums").returncode, 0)

    def test_missing_or_wrong_build_provenance_prevents_all_release_mutation(self):
        self.checksums()
        self.release("absent", fail_provenance=True)
        result = self.run_script("publish")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.actions(), ["view"])
        self.assertEqual(self.state()["release"], "absent")

    def test_absent_release_is_created_as_a_draft_then_published_once(self):
        self.checksums()
        self.release("absent")
        result = self.run_script("publish")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.actions(), ["view", "create", "upload", "view", "list", "edit"])
        state = self.state()
        self.assertEqual((state["release"], state["published"]), ("public", 1))
        self.assertEqual(state["uploaded"], ["Patina-9.8.7-android-tablet-tv.apk", "Patina-9.8.7-synthetic-sources.tar",
                                             "Patina-android.apk", "SHA256SUMS"])

    def test_only_the_highest_stable_version_becomes_latest(self):
        # The app reads releases/latest/download/update.json and refuses a
        # manifest older than one it accepted, so a maintenance release of an
        # older line must not take the Latest label.
        def release(tag, **flags):
            return {"tagName": tag, "isDraft": False, "isPrerelease": False, **flags}
        for others, latest in (
                ([], "--latest=true"),
                ([release("v9.8.6"), release("v9.7.10")], "--latest=true"),
                ([release("v9.10.0")], "--latest=false"),
                ([release("v10.0.0")], "--latest=false"),
                ([release("v9.9.0", isDraft=True), release("v10.0.0-beta.1", isPrerelease=True),
                  release("v9.9.9", isPrerelease=True), release("rehearsal-1001")], "--latest=true")):
            with self.subTest(others=[o["tagName"] for o in others]):
                self.checksums()
                self.release("absent", others=others)
                result = self.run_script("publish")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.state()["latest"], [latest])

    def test_beta_tag_publishes_as_prerelease_and_never_takes_latest(self):
        beta_tag = "v9.9.0-beta.1"
        env = dict(self.environment, GITHUB_REF="refs/tags/" + beta_tag)
        self.release("absent", tag=beta_tag)
        checksums = subprocess.run([sys.executable, str(SCRIPT), "checksums", str(self.dist), beta_tag],
                                   env=env, capture_output=True, text=True)
        self.assertEqual(checksums.returncode, 0, checksums.stderr)
        self.release("absent", tag=beta_tag)
        result = subprocess.run([sys.executable, str(SCRIPT), "publish", str(self.dist), beta_tag],
                                env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.actions(), ["view", "create", "upload", "view", "edit"])
        self.assertEqual(self.state()["latest"], ["--latest=false"])
        self.assertEqual(self.state()["prerelease"], ["--prerelease=true"])

    def test_an_unreadable_release_list_does_not_publish(self):
        self.checksums()
        self.release("absent", fail="list")
        result = self.run_script("publish")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("decide Latest", result.stderr)
        self.assertEqual(self.state()["release"], "draft")

    def test_preview_notes_are_given_to_the_new_draft(self):
        self.checksums()
        self.release("absent")
        notes = self.home / "notes.md"
        notes.write_text("## Preview builds: Windows installer\n")
        result = subprocess.run([sys.executable, str(SCRIPT), "publish", str(self.dist), TAG, str(notes)],
                                env=self.environment, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state()["notes"], "## Preview builds: Windows installer\n")

    def test_draft_retry_updates_notes_from_unsigned_to_signed(self):
        self.checksums()
        self.release("draft", notes="## Preview builds: Windows installer\n")
        notes = self.home / "notes.md"
        notes.write_text("")
        result = subprocess.run([sys.executable, str(SCRIPT), "publish", str(self.dist), TAG, str(notes)],
                                env=self.environment, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state()["notes"], "")
        self.assertEqual(self.state()["release"], "public")

    def test_draft_retry_updates_notes_from_signed_to_unsigned(self):
        self.checksums()
        self.release("draft", notes="")
        notes = self.home / "notes.md"
        notes.write_text("## Preview builds: macOS disk image\n")
        result = subprocess.run([sys.executable, str(SCRIPT), "publish", str(self.dist), TAG, str(notes)],
                                env=self.environment, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state()["notes"], "## Preview builds: macOS disk image\n")
        self.assertEqual(self.state()["release"], "public")

    def test_rehearsal_publishes_to_draft_without_making_public(self):
        self.checksums()
        self.release("absent")
        result = subprocess.run([sys.executable, str(SCRIPT), "publish", "--rehearsal", str(self.dist), TAG],
                                env=self.environment, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state()["release"], "draft")
        self.assertNotIn("published", self.state())
        self.assertEqual(self.actions(), ["view", "create", "upload", "view"])

    def test_interrupted_draft_is_completed_without_creating_again(self):
        self.checksums()
        self.release("draft")
        result = self.run_script("publish")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.actions(), ["view", "upload", "view", "list", "edit"])
        self.assertTrue(self.state()["clobber"])

    def test_files_left_on_the_draft_by_an_earlier_attempt_are_removed(self):
        self.checksums()
        self.release("draft", assets=["Patina-9.8.7-android-tablet-tv.apk", "Patina-9.8.7-renamed.apk"])
        result = self.run_script("publish")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.actions(), ["view", "upload", "view", "delete-asset", "list", "edit"])
        self.assertEqual(self.state()["assets"], self.state()["uploaded"])

    def test_public_release_is_refused_before_any_write(self):
        self.checksums()
        for command in ("checksums", "publish"):
            with self.subTest(command=command):
                self.release("public")
                result = self.run_script(command)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("already public", result.stderr)
                self.assertEqual(self.actions(), ["view"])
                self.assertEqual(self.state(), {"release": "public"})

    def test_unreadable_state_is_not_mistaken_for_absent(self):
        self.checksums()
        self.release("public", fail="view")
        result = self.run_script("publish")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("synthetic outage", result.stderr)
        self.assertEqual(self.actions(), ["view"])

    def test_release_published_during_upload_is_not_published_again(self):
        self.checksums()
        self.release("draft", publish_during_upload=True)
        result = self.run_script("publish")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stopped being a draft", result.stderr)
        self.assertNotIn("edit", self.actions())

    def test_failed_upload_leaves_the_draft_unpublished(self):
        self.checksums()
        self.release("absent", fail="upload")
        self.assertNotEqual(self.run_script("publish").returncode, 0)
        self.assertEqual(self.actions(), ["view", "create", "upload"])
        self.assertEqual(self.state()["release"], "draft")

    def test_files_changed_after_the_checksums_are_refused(self):
        self.checksums()
        for change in ("modify", "add", "remove"):
            with self.subTest(change=change):
                self.setUp()
                self.checksums()
                self.release("absent")
                if change == "modify":
                    (self.dist / "Patina-9.8.7-android-tablet-tv.apk").write_bytes(b"different bytes")
                elif change == "add":
                    (self.dist / "unlisted.bin").write_bytes(b"unlisted")
                else:
                    (self.dist / "Patina-9.8.7-android-tablet-tv.apk").unlink()
                result = self.run_script("publish")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("does not describe", result.stderr)
                self.assertEqual(self.actions(), ["view"])

    def test_the_permanent_apk_must_be_a_copy_of_the_released_one(self):
        versioned = self.dist / "Patina-9.8.7-android-tablet-tv.apk"
        permanent = self.dist / "Patina-android.apk"
        other = self.dist / "Patina-9.8.6-android-tablet-tv.apk"
        for files, accepted in (
                ({versioned: b"apk", permanent: b"apk"}, True),
                ({}, False),
                ({versioned: b"apk"}, False),
                ({permanent: b"apk"}, False),
                ({versioned: b"apk", permanent: b"older apk"}, False),
                ({versioned: b"apk", other: b"apk", permanent: b"apk"}, False)):
            with self.subTest(files=[path.name for path in files], accepted=accepted):
                for path in (versioned, permanent, other, self.dist / "SHA256SUMS"):
                    path.unlink(missing_ok=True)
                for path, data in files.items():
                    path.write_bytes(data)
                self.release("absent")
                result = self.run_script("checksums")
                self.assertEqual(result.returncode == 0, accepted, result.stderr)
                self.assertEqual((self.dist / "SHA256SUMS").exists(), accepted)
                if accepted:
                    self.assertIn("  Patina-android.apk\n", result.stdout)
                    continue
                # Not even with a checksum file that describes exactly these files.
                (self.dist / "SHA256SUMS").write_text("".join(
                    f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                    for path in sorted(self.dist.iterdir())))
                self.release("draft")
                result = self.run_script("publish")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Patina-android.apk", result.stderr)
                self.assertEqual(self.actions(), ["view"])

    def test_checksum_file_is_what_sha256sum_checks(self):
        self.checksums()
        text = (self.dist / "SHA256SUMS").read_text()
        self.assertEqual([line.split("  ", 1)[1] for line in text.splitlines()],
                         ["Patina-9.8.7-android-tablet-tv.apk", "Patina-9.8.7-synthetic-sources.tar",
                          "Patina-android.apk"])
        # Rewriting does not list the checksum file itself.
        self.release("absent")
        self.assertEqual(self.run_script("checksums").returncode, 0)
        self.assertEqual((self.dist / "SHA256SUMS").read_text(), text)
        if shutil.which("sha256sum"):
            subprocess.run(["sha256sum", "--check", "--strict", "SHA256SUMS"], cwd=self.dist,
                           check=True, capture_output=True)

    def test_empty_directory_and_nested_directories_are_refused(self):
        self.release("absent")
        (self.dist / "nested").mkdir()
        self.assertNotEqual(self.run_script("checksums").returncode, 0)
        shutil.rmtree(self.dist)
        self.dist.mkdir()
        result = self.run_script("checksums")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no files to release", result.stderr)


class SigningNotes(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.records = self.root / "signing-status"

    def script(self, *arguments, env=None):
        return subprocess.run([sys.executable, str(SCRIPT), *arguments], capture_output=True, text=True, env=env)

    def notes(self, **states):
        for platform, state in states.items():
            self.assertEqual(self.script("signing", platform, state, str(self.records)).returncode, 0)
        output = self.root / "notes.md"
        result = self.script("notes", str(self.records), str(output))
        return result, output.read_text() if output.exists() else None

    def test_unsigned_packages_are_called_previews(self):
        result, text = self.notes(macos="unsigned", windows="unsigned")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("## Preview builds: macOS disk image and Windows installer", text)
        self.assertIn("not signed with a Developer ID certificate and notarized", text)
        self.assertIn("not Authenticode-signed", text)

    def test_only_the_unsigned_platform_is_named(self):
        _, text = self.notes(macos="signed", windows="unsigned")
        self.assertIn("Windows installer", text)
        self.assertNotIn("macOS", text)

    def test_signed_everywhere_adds_only_the_install_steps(self):
        result, text = self.notes(macos="signed", windows="signed")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(text, install_notes())
        self.assertNotIn("Preview builds", text)

    def test_every_release_repeats_the_downloader_code_and_link(self):
        for states in ({"macos": "signed", "windows": "signed"}, {"macos": "unsigned", "windows": "unsigned"}):
            self.setUp()
            _, text = self.notes(**states)
            self.assertIn("8871993", text)
            self.assertIn("releases/latest/download/Patina-android.apk", text)
            self.assertTrue(text.startswith("## Install on Android TV and Fire TV"))

    def test_a_missing_or_unknown_record_fails(self):
        result, _ = self.notes(macos="signed")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no signing record for windows", result.stderr)
        self.assertNotEqual(self.script("signing", "linux", "signed", str(self.records)).returncode, 0)
        self.assertNotEqual(self.script("signing", "macos", "maybe", str(self.records)).returncode, 0)


if __name__ == "__main__":
    unittest.main()
