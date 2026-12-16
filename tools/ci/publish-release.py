#!/usr/bin/env python3
"""Publish a tagged release exactly once.

A public release is immutable: people have downloaded its files, and the
checksums and provenance attestations name those exact bytes. This script
therefore only ever writes to a release that is absent or still a draft, and
publishes it once every file is uploaded. An interrupted run leaves a draft,
which a rerun completes; a release that is already public is refused, and the
fix is a new version.

The macOS and Windows packages are platform-signed only when the signing
credentials exist. Each signing job records what it did (`signing`), and the
release notes then give the Downloader install steps and say plainly which
packages are unsigned previews (`notes`).

Usage (with GH_TOKEN and GH_REPO in the environment for checksums/publish):
  publish-release.py checksums DIR TAG          refuse a public release, write DIR/SHA256SUMS
  publish-release.py publish DIR TAG [NOTES]    create or reuse the draft (NOTES prepended to the
                                                generated notes), upload DIR/*, publish
  publish-release.py signing PLATFORM STATE DIR record STATE (signed|unsigned) as DIR/PLATFORM.json
  publish-release.py notes DIR OUTPUT           write release notes from DIR's signing records
"""
import hashlib
import importlib.util
import json
import os
import re
from pathlib import Path
import subprocess
import sys

CHECKSUMS = "SHA256SUMS"
# The only signature file a release carries: it signs update.json, which
# SHA256SUMS lists (tools/ci/update_manifest.py).
MANIFEST_SIGNATURE = "update.json.minisig"
# releases/latest/download/Patina-android.apk is registered outside this
# repository, where it cannot be changed (docs/release.md). Never rename it.
PERMANENT_APK = "Patina-android.apk"
SPEC = importlib.util.spec_from_file_location("build_provenance", Path(__file__).with_name("build-provenance.py"))
provenance = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(provenance)


def gh(*arguments):
    return subprocess.run(["gh", *arguments], capture_output=True, text=True)


def describe(tag):
    """(absent, draft or public; the names of its files). Anything unclear is
    an error, never "absent"."""
    result = gh("release", "view", tag, "--json", "isDraft,tagName,assets")
    if result.returncode != 0:
        if "release not found" in result.stderr.lower():
            return "absent", []
        raise SystemExit(f"could not read the state of release {tag}: {result.stderr.strip()}")
    release = json.loads(result.stdout)
    files = release.get("assets", [])
    if (release.get("tagName") != tag or not isinstance(release.get("isDraft"), bool)
            or not isinstance(files, list) or not all(isinstance(f, dict) and isinstance(f.get("name"), str) for f in files)):
        raise SystemExit(f"unexpected description of release {tag}: {result.stdout.strip()}")
    return ("draft" if release["isDraft"] else "public"), [f["name"] for f in files]


def release_state(tag):
    return describe(tag)[0]


def refuse_public(tag):
    state = release_state(tag)
    if state == "public":
        raise SystemExit(
            f"release {tag} is already public: published files are never replaced. "
            "Release a new version instead.")
    return state


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def entries(directory):
    found = sorted(directory.iterdir(), key=lambda path: path.name)
    if any(not path.is_file() or path.is_symlink() for path in found):
        raise SystemExit(f"{directory} must hold only regular files")
    return found


def assets(directory):
    """Every file to release, by name, checksum file and manifest signature aside.

    The signature signs update.json, which SHA256SUMS lists, so listing the
    signature too would make each depend on the other."""
    files = [path for path in entries(directory) if path.name not in (CHECKSUMS, MANIFEST_SIGNATURE)]
    if not files:
        raise SystemExit(f"no files to release in {directory}")
    return files


def signatures(directory):
    """update.json.minisig when it is released, beside the update.json it signs."""
    found = [path for path in entries(directory) if path.name == MANIFEST_SIGNATURE]
    if found and "update.json" not in {path.name for path in assets(directory)}:
        raise SystemExit(f"{MANIFEST_SIGNATURE} signs an update.json that is not released")
    return found


def check_permanent_apk(directory):
    """The APK with the permanent name is exactly this release's APK.

    Every release and rehearsal includes Android (release-plan.py). The APK is
    found by pattern: a rehearsal's tag does not hold the version."""
    versioned = [path for path in assets(directory) if path.match("Patina-*-android-tablet-tv.apk")]
    permanent = directory / PERMANENT_APK
    if len(versioned) != 1 or not permanent.is_file():
        raise SystemExit(f"a release needs one versioned Android APK and its copy {PERMANENT_APK}")
    if digest(versioned[0]) != digest(permanent):
        raise SystemExit(f"{PERMANENT_APK} is not a copy of {versioned[0].name}")


def write_checksums(directory):
    """The format `sha256sum --check` reads, names without a directory."""
    lines = [f"{digest(path)}  {path.name}\n" for path in assets(directory)]
    (directory / CHECKSUMS).write_text("".join(lines))
    return lines


def verify_checksums(directory):
    """The files about to be uploaded are exactly the ones that were attested."""
    listed = (directory / CHECKSUMS).read_text().splitlines(keepends=True)
    actual = [f"{digest(path)}  {path.name}\n" for path in assets(directory)]
    if listed != actual:
        raise SystemExit(f"{directory}/{CHECKSUMS} does not describe the files beside it")


def must(*arguments):
    result = gh(*arguments)
    if result.returncode != 0:
        raise SystemExit(f"gh {' '.join(arguments[:3])} failed: {result.stderr.strip()}")


# What platform trust each signed package gets, and what an unsigned one lacks.
SIGNED_PLATFORMS = {
    "macos": ("macOS disk image", "signed with a Developer ID certificate and notarized by Apple",
              "Gatekeeper blocks it until you allow it"),
    "windows": ("Windows installer", "Authenticode-signed",
                "SmartScreen warns before it runs"),
}


def record_signing(platform, state, directory):
    if platform not in SIGNED_PLATFORMS or state not in ("signed", "unsigned"):
        raise SystemExit(f"unknown signing record: {platform} {state}")
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{platform}.json").write_text(json.dumps({"platform": platform, "signed": state == "signed"}) + "\n")


def platform_signed(directory, platform):
    path = directory / f"{platform}.json"
    if not path.is_file():
        raise SystemExit(f"no signing record for {platform} in {directory}")
    record = json.loads(path.read_text())
    if record.get("platform") != platform or not isinstance(record.get("signed"), bool):
        raise SystemExit(f"malformed signing record: {path}")
    return record["signed"]


INSTALL_NOTES = """## Install on Android TV and Fire TV

Install the Downloader app, enter the code **8871993**, and allow installs from Downloader. The code always installs the latest stable release, which is not necessarily this one. Beta releases come through **Settings → General → Update channel**. The link behind the code is https://github.com/teng-lin/patina-iptv/releases/latest/download/Patina-android.apk.

"""


def release_notes(directory):
    """The Downloader install steps, then the actual signing result for every desktop preview."""
    states = {platform: platform_signed(directory, platform) for platform in SIGNED_PLATFORMS}
    previews = [platform for platform, signed in states.items() if not signed]
    if not previews:
        return INSTALL_NOTES
    lines = [INSTALL_NOTES.rstrip("\n"), "", "## Preview builds: " + " and ".join(SIGNED_PLATFORMS[p][0] for p in previews), ""]
    for platform in previews:
        name, trust, warning = SIGNED_PLATFORMS[platform]
        lines.append(f"- The {name} is a **preview**: it is not {trust}, so {warning}. "
                     "The README explains how to open it.")
    lines += ["", "Signed packages follow once signed policy and credentials are configured. SHA256SUMS and the "
              "build provenance attestations cover every file either way.", ""]
    return "\n".join(lines)


def stable_version(tag):
    match = re.fullmatch(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", tag or "")
    return tuple(map(int, match.groups())) if match else None


def is_beta_tag(tag):
    return re.fullmatch(
        r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-beta\.([1-9][0-9]*)",
        tag or "",
    ) is not None


def highest_stable(tag):
    """Whether `tag` is above every other published stable vMAJOR.MINOR.PATCH release."""
    version = stable_version(tag)
    if version is None:
        raise SystemExit(f"{tag} is not a vMAJOR.MINOR.PATCH release tag")
    result = gh("release", "list", "--json", "tagName,isDraft,isPrerelease", "--limit", "1000")
    if result.returncode != 0:
        raise SystemExit(f"could not list releases to decide Latest: {result.stderr.strip()}")
    releases = json.loads(result.stdout)
    if not isinstance(releases, list) or len(releases) >= 1000:
        raise SystemExit("could not read the complete list of releases to decide Latest")
    others = [stable_version(release.get("tagName")) for release in releases
              if not release.get("isDraft") and not release.get("isPrerelease") and release.get("tagName") != tag]
    return all(other is None or other < version for other in others)


def publish(directory, tag, notes=None, rehearsal=False):
    state = refuse_public(tag)
    verify_checksums(directory)
    check_permanent_apk(directory)
    # Verify actual final bytes before creating, uploading to or publishing a draft.
    # A GitHub release-membership predicate is not build provenance.
    provenance.verify(directory, os.environ.get("GH_REPO"), os.environ.get("GITHUB_SHA"),
                      os.environ.get("GITHUB_REF"))
    if state == "absent":
        extra = ["--notes-file", str(notes)] if notes is not None and notes.read_text().strip() else []
        must("release", "create", tag, "--verify-tag", "--draft", "--generate-notes", *extra)
    elif notes is not None:
        must("release", "edit", tag, "--notes-file", str(notes))
    # Replacing is safe only here: the release was just seen to be a draft.
    files = [*assets(directory), *signatures(directory), directory / CHECKSUMS]
    must("release", "upload", tag, *(str(path) for path in files), "--clobber")
    state, present = describe(tag)
    if state != "draft":
        raise SystemExit(f"release {tag} stopped being a draft during the upload; not publishing")
    # An earlier attempt may have left files this one does not have: they are
    # in neither SHA256SUMS nor the attestations, so they must not go public.
    for name in sorted(set(present) - {path.name for path in files}):
        must("release", "delete-asset", tag, name, "--yes")
    if not rehearsal:
        if is_beta_tag(tag):
            # Beta releases are always published as GitHub Pre-releases so
            # stable clients reading releases/latest/download/update.json never see them.
            must("release", "edit", tag, "--draft=false", "--prerelease=true", "--latest=false")
        else:
            # The app finds new stable releases through GitHub's "Latest" label
            # (releases/latest/download/update.json), and refuses a manifest older
            # than one it accepted. A maintenance release of an older line must
            # never take the label from a higher version.
            latest = "true" if highest_stable(tag) else "false"
            must("release", "edit", tag, "--draft=false", f"--latest={latest}")


def main(arguments):
    rehearsal = False
    if "--rehearsal" in arguments:
        rehearsal = True
        arguments = [a for a in arguments if a != "--rehearsal"]
    if os.environ.get("IPTV_RELEASE_REHEARSAL") == "1":
        rehearsal = True

    command = arguments[0] if arguments else None
    if command == "signing" and len(arguments) == 4:
        record_signing(arguments[1], arguments[2], Path(arguments[3]))
        return
    if command == "notes" and len(arguments) == 3:
        text = release_notes(Path(arguments[1]))
        Path(arguments[2]).write_text(text)
        print(text)
        return
    if not (command == "checksums" and len(arguments) == 3 or command == "publish" and len(arguments) in (3, 4)):
        raise SystemExit(__doc__)
    directory, tag = Path(arguments[1]), arguments[2]
    if command == "checksums":
        refuse_public(tag)
        check_permanent_apk(directory)
        sys.stdout.writelines(write_checksums(directory))
    else:
        publish(directory, tag, Path(arguments[3]) if len(arguments) == 4 else None, rehearsal=rehearsal)
        print(f"{'rehearsed' if rehearsal else 'published'} {tag}")


if __name__ == "__main__":
    main(sys.argv[1:])
