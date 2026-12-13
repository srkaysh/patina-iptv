#!/usr/bin/env python3
"""Decide what a run of the release workflow packages, and refuse the runs
that must not start, before anything is built.

Three kinds of run exist (.github/workflows/release.yml):

- a pushed `v*` tag: the release. Android and desktop, signed in the protected
  `release` environment and published.
- a manual run on master without `rehearsal`: the same packaging and signing,
  with the selected platforms, and no publication unless promoting a tag.
- a manual promotion on master: sign and publish the exact Android and desktop
  artifacts from a successful master validation run for an existing tag.
- a manual run with `rehearsal`, on any branch: the whole pipeline against a
  throwaway draft release. Its signing jobs run in the `release-rehearsal`
  environment and receive no release credential, so it covers exactly the
  platforms that can be packaged without one: Android (signed with a key made
  for the run, tools/ci/sign-android.sh) and the desktop previews. An IPA
  cannot be signed without the distribution certificate and provisioning
  profile, so a rehearsal of `all` is refused here rather than failing in the
  signing job an hour later.

Reads EVENT_NAME, REF, PLATFORMS, REHEARSAL and REQUIRE_PUBLISH_APPROVAL from
the environment and writes `desktop_matrix` and `signing_matrix` to the file
named by GITHUB_OUTPUT.
"""
import json
import os
from pathlib import Path
import re
import tomllib

import changelog_sections

SELECTIONS = ("android-desktop", "android", "desktop", "all")
REHEARSAL_SELECTION = "android-desktop"


def check_promotion(event, ref, selection, rehearsal, tag, run):
    if not (tag or run):
        return
    if (event, ref, selection, rehearsal) != ("workflow_dispatch", "refs/heads/master", "android-desktop", "false"):
        raise ValueError("promotion requires a manual Android and desktop release on master")
    if not re.fullmatch(
        r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-beta\.[1-9][0-9]*)?",
        tag,
    ):
        raise ValueError("promotion requires an existing vMAJOR.MINOR.PATCH or vMAJOR.MINOR.PATCH-beta.N tag")
    if not re.fullmatch(r"[1-9][0-9]*", run):
        raise ValueError("promotion requires a numeric master Validation run ID")


def check_publish_approval(event, rehearsal, tag, run, require_publish_approval):
    if require_publish_approval not in ("true", "false"):
        raise ValueError(
            f"REQUIRE_PUBLISH_APPROVAL must be true or false, not {require_publish_approval!r}"
        )
    if require_publish_approval != "true":
        return
    if event != "workflow_dispatch":
        raise ValueError("require_publish_approval is only valid on a manual promotion")
    if rehearsal == "true":
        raise ValueError("require_publish_approval cannot be combined with rehearsal")
    if not (tag and run):
        raise ValueError(
            "require_publish_approval requires a publishable promotion (promote_tag and validation_run)"
        )


def plan(event, ref, selection, rehearsal):
    """The platforms to package: [{"platform": ..., "os": ...}]."""
    if event not in ("push", "workflow_dispatch"):
        raise SystemExit(f"the release workflow does not run on {event!r} events")
    if rehearsal not in ("true", "false"):
        raise SystemExit(f"REHEARSAL must be true or false, not {rehearsal!r}")
    if selection not in SELECTIONS:
        raise SystemExit(f"unknown platform selection {selection!r}")
    if event == "push":
        if not ref.startswith("refs/tags/v"):
            raise SystemExit(f"a pushed release must be a v* tag, not {ref}")
        if rehearsal == "true" or selection != "android-desktop":
            raise SystemExit("a pushed tag is always a real Android and desktop release")
    elif rehearsal == "true":
        if selection == "all":
            raise SystemExit(
                "A rehearsal cannot include iOS: signing the IPA needs the distribution certificate and "
                "provisioning profile, and a rehearsal never receives release credentials. "
                f"Rehearse with platforms={REHEARSAL_SELECTION}; validate iOS with a manual platforms=all run on master.")
        if selection != REHEARSAL_SELECTION:
            raise SystemExit(
                f"A rehearsal requires the complete Android and desktop matrix (platforms={REHEARSAL_SELECTION}), "
                f"not platforms={selection}")
    elif ref != "refs/heads/master":
        raise SystemExit(
            f"A manual run that is not a rehearsal signs with the release credentials and only runs on master, not {ref}")
    platforms = []
    if selection in ("android", "android-desktop", "all"):
        platforms.append({"platform": "android", "os": "ubuntu-24.04"})
    if selection in ("desktop", "android-desktop", "all"):
        platforms += [
            {"platform": "linux", "os": "ubuntu-24.04"},
            {"platform": "macos", "os": "macos-15"},
        ]
    if selection == "all":
        platforms.append({"platform": "ios", "os": "macos-15"})
    return platforms


def check_changelog(root, ref):
    version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if ref.startswith("refs/tags/") and ref != "refs/tags/v" + version:
        raise ValueError("release tag must match the workspace version")
    text = (root / "CHANGELOG.md").read_text()
    # Betas too need their own section: `## [Unreleased]` never stands in
    # (docs/release.md, "Release notes"). Headings and bullets inside HTML
    # comments are not real, and a duplicate section is an error.
    parsed = changelog_sections.Changelog(text)
    if not parsed.has_entries(parsed.section(version)):
        raise ValueError(f"CHANGELOG.md needs a nonempty [{version}] release section")


def main():
    environment = os.environ
    rehearsal = environment.get("REHEARSAL", "")
    event, ref = environment.get("EVENT_NAME", ""), environment.get("REF", "")
    selection = environment.get("PLATFORMS", "")
    tag, run = environment.get("PROMOTE_TAG", ""), environment.get("VALIDATION_RUN", "")
    require_publish_approval = environment.get("REQUIRE_PUBLISH_APPROVAL", "false")
    check_promotion(event, ref, selection, rehearsal, tag, run)
    check_publish_approval(event, rehearsal, tag, run, require_publish_approval)
    platforms = plan(event, ref, selection, rehearsal)
    if rehearsal != "true" and not tag:
        check_changelog(Path.cwd(), ref)
    # Linux packages are not platform-signed; the others pass through the signing job.
    signing = [entry for entry in platforms if entry["platform"] != "linux"]
    desktop = [entry for entry in platforms if entry["platform"] != "android"]
    with open(environment["GITHUB_OUTPUT"], "a") as output:
        output.write("desktop_matrix=" + json.dumps({"include": desktop}) + "\n")
        output.write("signing_matrix=" + json.dumps({"include": signing}) + "\n")
    names = ", ".join(entry["platform"] for entry in platforms)
    if rehearsal == "true":
        print(f"rehearsal of {names}: no release credentials, throwaway Android key, unsigned desktop previews")
    else:
        print(f"packaging {names} with the release credentials")


if __name__ == "__main__":
    main()
