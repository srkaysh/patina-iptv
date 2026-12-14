#!/usr/bin/env python3
"""Bump workspace and package versions without resolving dependency updates (Python 3.11+)."""
import argparse
import json
from pathlib import Path
import re
import tomllib


VERSION_RE = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-beta\.([1-9][0-9]*))?"
)


def parse_version(value):
    match = VERSION_RE.fullmatch(value)
    if not match:
        raise ValueError("Version must be MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-beta.N (no leading zeros)")
    major, minor, patch = int(match[1]), int(match[2]), int(match[3])
    beta = int(match[4]) if match[4] is not None else None
    # Sort key: stable (1, 0) sorts above any beta (0, N) for the same core version.
    return (major, minor, patch, 1 if beta is None else 0, 0 if beta is None else beta)


def bump(root, requested, dry_run=False):
    manifest = root / "Cargo.toml"
    original = manifest.read_text()
    workspace = tomllib.loads(original)["workspace"]
    current = workspace["package"]["version"]
    major, minor, patch, is_stable, beta = parse_version(current)
    if requested == "beta":
        if is_stable:
            version = f"{major}.{minor + 1}.0-beta.1"
        else:
            version = f"{major}.{minor}.{patch}-beta.{beta + 1}"
    elif requested in ("major", "minor", "patch"):
        numbers = [major, minor, patch]
        index = ("major", "minor", "patch").index(requested)
        if is_stable or index < 2:
            numbers[index] += 1
            numbers[index + 1:] = [0] * (2 - index)
        version = ".".join(map(str, numbers))
    else:
        version = requested
    if parse_version(version) <= parse_version(current):
        raise ValueError(f"New version must be greater than {current}")
    new_major, new_minor, new_patch, new_stable, new_beta = parse_version(version)
    new_stage = 99 if new_stable else new_beta
    new_code = 10_000_000 + new_major * 10_000_000 + new_minor * 100_000 + new_patch * 100 + new_stage
    if new_minor > 99 or new_patch > 999 or (not new_stable and new_beta > 98) or new_code > 2_100_000_000:
        raise ValueError(f"Version {version} exceeds release version-code allocation")

    names = set()
    for member in workspace["members"]:
        package = tomllib.loads((root / member / "Cargo.toml").read_text())["package"]
        if package.get("version") == {"workspace": True}:
            names.add(package["name"])
    changes = {}
    locks = [
        ("Cargo.lock", names, names),
        # Match UNPACKAGED_MEMBERS in check-package-lock.py. The tunnel is
        # a separate native library built from the workspace lock.
        ("tools/ci/package.Cargo.lock", names, names - {"iptv-tui", "iptv-test-headless", "iptv-tunnel"}),
    ]
    # Each standalone workspace names a subset of Patina crates. Keep its
    # own package version independent while updating those local crates.
    for relative in ("fuzz/Cargo.lock", "experiments/meow-rs/Cargo.lock"):
        if (root / relative).is_file():
            locks.append((relative, names, set()))
    tizen_manifest = root / "hosts/tizen-nsh/Cargo.toml"
    if tizen_manifest.is_file():
        original_tizen = tizen_manifest.read_text()
        tizen = tomllib.loads(original_tizen)["package"]
        if tizen["version"] != current:
            raise ValueError("hosts/tizen-nsh/Cargo.toml version is out of sync")
        updated_tizen, count = re.subn(
            r'(^\[package\]\n(?:(?!^\[).*\n)*?^version = ")[^"\n]+("$)',
            lambda match: match[1] + version + match[2], original_tizen, flags=re.MULTILINE,
        )
        if count != 1:
            raise ValueError("Could not locate the Tizen package version")
        changes[tizen_manifest] = updated_tizen
        tizen_names = {tizen["name"]}
        locks.append(("hosts/tizen-nsh/Cargo.lock", names | tizen_names, tizen_names))

    for relative, local_names, required in locks:
        lock = root / relative
        blocks = lock.read_text().split("[[package]]")
        found = set()
        for index, block in enumerate(blocks[1:], 1):
            package = tomllib.loads(block)
            if package["name"] in local_names and "source" not in package:
                if package["version"] != current:
                    raise ValueError(f"{relative} version is out of sync: {package['name']}")
                blocks[index] = block.replace(f'version = "{current}"', f'version = "{version}"', 1)
                found.add(package["name"])
        if not found or not required <= found:
            raise ValueError(f"Workspace packages missing from {relative}; regenerate it first")
        changes[lock] = "[[package]]".join(blocks)
    updated, count = re.subn(
        r'(\[workspace\.package\]\s*\nversion = ")[^"]+(")',
        lambda match: match[1] + version + match[2], original,
    )
    if count != 1:
        raise ValueError("Could not locate workspace.package.version")
    config_path = root / "crates/iptv-app/nsh.json"
    config = json.loads(config_path.read_text())
    config["version"] = version
    changes[manifest] = updated
    changes[config_path] = json.dumps(config, indent=2) + "\n"
    if not dry_run:
        for path, content in changes.items():
            path.write_text(content)
    return current, version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="patch, minor, major, beta, or an explicit MAJOR.MINOR.PATCH[-beta.N]")
    parser.add_argument("--dry-run", action="store_true", help="validate and preview without writing")
    args = parser.parse_args()
    try:
        old, new = bump(Path(__file__).resolve().parents[1], args.version, args.dry_run)
    except (ValueError, OSError, KeyError) as error:
        parser.exit(1, f"error: {error}\n")
    print(f"{'Would bump' if args.dry_run else 'Bumped'} {old} -> {new}")
    print("Review and commit the changes. A release also needs its CHANGELOG.md section: "
          "tools/prepare-release.py lists its pull requests (docs/release.md, Release notes).")


if __name__ == "__main__":
    main()
