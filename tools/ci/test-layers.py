#!/usr/bin/env python3
"""Check layer boundaries for every Patina dependency declared to Cargo."""

import json
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[2]
MANIFESTS = ("Cargo.toml", "hosts/tizen-nsh/Cargo.toml", "fuzz/Cargo.toml")
LAYERS = {
    "iptv-core": "domain",
    "iptv-epg": "domain",
    "iptv-guide": "domain",
    "iptv-import": "domain",
    "iptv-library": "domain",
    "iptv-providers": "domain",
    "iptv-search": "domain",
    "iptv-settings": "domain",
    "iptv-cast": "adapters",
    "iptv-net": "adapters",
    "iptv-player-mpv": "adapters",
    "iptv-sqlcipher-init": "adapters",
    "iptv-store-sqlite": "adapters",
    "iptv-sync": "adapters",
    "iptv-tunnel": "adapters",
    "iptv-web": "adapters",
    "iptv-runtime": "application",
    "iptv-nav": "presentation",
    "iptv-presentation": "presentation",
    "iptv-app": "view",
    "nsh-tv": "view",
    "iptv-tui": "host",
    "patina-tizen": "host",
    "iptv-import-fuzz": "fuzz",
    "iptv-test-headless": "test",
}
ALLOWED = {
    "domain": {"domain"},
    "adapters": {"domain", "adapters"},
    "application": {"domain", "adapters"},
    "presentation": {"domain"},
    "view": {"domain", "adapters", "application", "presentation", "view"},
    "host": {"view", "domain", "adapters"},
    "fuzz": {"domain", "adapters"},
    "test": {"application"},
}
# The old bridge shares iptv-web with the browser's adapters. Only the
# bridge can use presentation, and only while its feature is enabled.
BRIDGE_DEPENDENCIES = {"iptv-nav", "iptv-presentation"}
# The native player draws through NSH. The views and entry points reach NSH
# directly to assemble a platform host, and nsh-tv decodes its input.
NSH_USERS = {
    "iptv-player-mpv",
    "iptv-app",
    "nsh-tv",
    "iptv-tui",
    "patina-tizen",
    "iptv-test-headless",
}


def metadata(manifest):
    return json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1",
             "--manifest-path", ROOT / manifest],
            cwd=ROOT,
        )
    )


def bridge_gates(package, dependency):
    name = dependency["rename"] or dependency["name"]
    activation = f"dep:{name}"
    features = package["features"]
    return (
        dependency["kind"] is None
        and dependency["optional"]
        and activation in features.get("bridge", ())
        and all(
            effect not in {activation, name} and not effect.startswith(f"{name}/")
            for feature, effects in features.items()
            if feature != "bridge"
            for effect in effects
        )
    )


def headless_ledger_gate(package, dependency):
    """The one reach of the harness down into the domain layer: iptv-import's
    ledger of off-engine work in flight (`work_ledger`), for the audit report.
    It is optional, enabled only by `boundary-audit` (the test-support switch
    of the harness), with no extra features. That only `work_ledger` is used is
    checked on the harness's source by `test_headless_uses_only_the_work_ledger`.
    """
    activation = "dep:iptv-import"
    features = package["features"]

    def reaches(effect):
        # A weak `iptv-import?/x` adds `x` whenever something else activates it.
        return effect in {activation, "iptv-import"} or effect.startswith(("iptv-import/", "iptv-import?/"))

    return (
        dependency["kind"] is None
        and dependency["optional"]
        and not dependency.get("target")
        and not dependency.get("features")
        and activation in features.get("boundary-audit", ())
        # Only boundary-audit's own `dep:iptv-import` is exempt, not the rest of its list.
        and all(
            not reaches(effect)
            for feature, effects in features.items()
            for effect in effects
            if (feature, effect) != ("boundary-audit", activation)
        )
    )


def bridge_features(features):
    blocked = {"bridge"}
    while True:
        aliases = {
            feature for feature, effects in features.items()
            if blocked.intersection(effects)
        }
        if aliases <= blocked:
            return blocked
        blocked.update(aliases)


def adapters_only(package, dependency, blocked):
    name = dependency["rename"] or dependency["name"]
    forwarded = {
        f"{name}{weak}/{feature}" for weak in ("", "?") for feature in blocked
    }
    return (
        not dependency["uses_default_features"]
        and not blocked.intersection(dependency["features"])
        and not any(
            forwarded.intersection(effects)
            for effects in package["features"].values()
        )
    )


def allowed(package, dependency, blocked):
    user, name = package["name"], dependency["name"]
    if name in BRIDGE_DEPENDENCIES and user == "iptv-web":
        return bridge_gates(package, dependency)
    if name == "iptv-web" and LAYERS[user] in {"adapters", "application"}:
        return adapters_only(package, dependency, blocked)
    if name == "iptv-presentation":
        return user == "iptv-app"
    if user == "iptv-test-headless" and name == "iptv-import":
        return headless_ledger_gate(package, dependency)
    if name == "iptv-test-headless":
        return user == "iptv-app" and dependency.get("kind") == "dev"
    if name in LAYERS:
        return LAYERS[name] in ALLOWED[LAYERS[user]]
    if name.startswith("nsh-"):
        return user in NSH_USERS
    return not name.startswith("iptv-")


class LayerBoundaries(unittest.TestCase):
    def test_manifest_dependencies(self):
        packages = {}
        for manifest in MANIFESTS:
            workspace = metadata(manifest)
            members = set(workspace["workspace_members"])
            packages.update(
                (package["name"], package)
                for package in workspace["packages"]
                if package["id"] in members
            )
        self.assertEqual(set(packages), set(LAYERS))
        blocked = bridge_features(packages["iptv-web"]["features"])
        for user, package in packages.items():
            for dependency in package["dependencies"]:
                name = dependency["name"]
                kind = dependency["kind"] or "normal"
                target = dependency["target"] or "all targets"
                with self.subTest(user=user, name=name, kind=kind, target=target):
                    self.assertTrue(allowed(package, dependency, blocked),
                                    f"{user} cannot depend on {name} ({kind}, {target})")

    def test_headless_reaches_iptv_import_only_for_the_ledger_under_boundary_audit(self):
        package = {"name": "iptv-test-headless",
                   "features": {"boundary-audit": ["iptv-runtime/test-support", "dep:iptv-import"]}}
        dependency = {"name": "iptv-import", "rename": None, "optional": True,
                      "kind": None, "features": [], "target": None}
        self.assertTrue(allowed(package, dependency, set()))
        for change in ({"optional": False}, {"kind": "dev"}, {"kind": "build"},
                       {"features": ["work-ledger"]}, {"target": "cfg(unix)"}):
            self.assertFalse(allowed(package, {**dependency, **change}, set()), change)
        # Switched on by another feature, or not by boundary-audit at all.
        for other in ("dep:iptv-import", "iptv-import", "iptv-import/work-ledger", "iptv-import?/work-ledger"):
            self.assertFalse(allowed({**package, "features": {**package["features"], "other": [other]}},
                                     dependency, set()), other)
        # boundary-audit itself forwards a feature (strong or weak) to the ledger dependency.
        for forwarded in ("iptv-import/work-ledger", "iptv-import?/work-ledger"):
            audit = [*package["features"]["boundary-audit"], forwarded]
            self.assertFalse(allowed({**package, "features": {"boundary-audit": audit}}, dependency, set()),
                             forwarded)
        self.assertFalse(allowed({**package, "features": {"boundary-audit": []}}, dependency, set()))

    def test_headless_uses_only_the_work_ledger(self):
        for source in sorted((ROOT / "crates/iptv-test-headless/src").rglob("*.rs")):
            text = source.read_text()
            for line in text.splitlines():
                code = line.split("//")[0]
                if "iptv_import" in code:
                    self.assertIn("iptv_import::work_ledger", code,
                                  f"{source.name}: the harness may name only iptv_import::work_ledger")

    def test_bridge_dependency_requires_the_bridge_feature(self):
        package = {"name": "iptv-web", "features": {"bridge": ["dep:nav"]}}
        dependency = {"name": "iptv-nav", "rename": "nav", "optional": True, "kind": None}
        self.assertTrue(allowed(package, dependency, set()))
        for change in ({"optional": False}, {"kind": "dev"}, {"kind": "build"}):
            self.assertFalse(allowed(package, {**dependency, **change}, set()))
        for effect in ("dep:nav", "nav", "nav/some-feature"):
            package["features"]["other"] = [effect]
            self.assertFalse(allowed(package, dependency, set()))

    def test_lower_layer_cannot_enable_the_web_bridge(self):
        blocked = bridge_features({
            "default": ["bridge"],
            "bridge": ["dep:nav"],
            "combined": ["default", "adapters"],
            "adapters": [],
        })
        self.assertEqual(blocked, {"default", "bridge", "combined"})
        package = {"name": "iptv-runtime", "features": {}}
        dependency = {"name": "iptv-web", "rename": "web",
                      "uses_default_features": False, "features": ["adapters"]}
        self.assertTrue(allowed(package, dependency, blocked))
        self.assertFalse(allowed(package, {**dependency, "uses_default_features": True}, blocked))
        for feature in blocked:
            self.assertFalse(allowed(package, {**dependency, "features": [feature]}, blocked))
            for weak in ("", "?"):
                package["features"]["ui"] = [f"web{weak}/{feature}"]
                self.assertFalse(allowed(package, dependency, blocked))
        package["features"]["ui"] = ["web?/adapters"]
        self.assertTrue(allowed(package, dependency, blocked))

    def test_only_front_ends_can_depend_on_presentation(self):
        dependency = {"name": "iptv-presentation", "rename": None, "optional": True, "kind": None}
        for user in set(LAYERS) - {"iptv-app", "iptv-web"}:
            self.assertFalse(allowed({"name": user}, dependency, set()))
        self.assertTrue(allowed({"name": "iptv-app"}, dependency, set()))
        bridge = {"name": "iptv-web", "features": {"bridge": ["dep:iptv-presentation"]}}
        self.assertTrue(allowed(bridge, dependency, set()))

    def test_renamed_target_dependency_cannot_cross_layers(self):
        runtime = {"name": "iptv-runtime"}
        dependency = {"name": "iptv-nav", "rename": "remote_keys",
                      "optional": True, "kind": "dev", "target": "cfg(windows)"}
        self.assertFalse(allowed(runtime, dependency, set()))

    def test_test_headless_is_dev_only_for_app_and_never_depends_on_app(self):
        dev_dep = {"name": "iptv-test-headless", "rename": None, "optional": False, "kind": "dev"}
        normal_dep = {**dev_dep, "kind": None}
        self.assertTrue(allowed({"name": "iptv-app"}, dev_dep, set()))
        self.assertFalse(allowed({"name": "iptv-app"}, normal_dep, set()))
        self.assertFalse(allowed({"name": "iptv-runtime"}, dev_dep, set()))
        app_dep = {"name": "iptv-app", "rename": None, "optional": False, "kind": None}
        self.assertFalse(allowed({"name": "iptv-test-headless"}, app_dep, set()))


if __name__ == "__main__":
    unittest.main()
