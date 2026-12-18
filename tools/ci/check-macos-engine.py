#!/usr/bin/env python3
"""Require the app-only VPN engine in a macOS app bundle, where the app loads it.

Usage: check-macos-engine.py Patina.app

macOS releases bundle libiptv_tunnel.dylib in Contents/Frameworks. PATINA_VPN=0
asks for a package without it, which must then not carry the library. On a Mac
the library must also export the versioned entry point, name itself
@rpath/libiptv_tunnel.dylib, link only the system and carry a valid signature.
"""
import os
from pathlib import Path
import subprocess
import sys

ENGINE = "libiptv_tunnel.dylib"
ENTRY = "_patina_tunnel_v1"
SYSTEM = ("/usr/lib/", "/System/")


def tool(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def inspect_macho(path):
    """What is wrong with the Mach-O file at `path`, as a list of reasons."""
    problems = []
    if ENTRY not in tool("nm", "-gU", str(path)).split():
        problems.append(f"does not export {ENTRY[1:]}")
    identifier = tool("otool", "-D", str(path)).splitlines()[1:]
    if identifier != [f"@rpath/{ENGINE}"]:
        problems.append(f"install name is {identifier}, not @rpath/{ENGINE}")
    for line in tool("otool", "-L", str(path)).splitlines()[1:]:
        reference = line.strip().split(" (compatibility")[0]
        if reference != f"@rpath/{ENGINE}" and not reference.startswith(SYSTEM):
            problems.append(f"links outside the system: {reference}")
    signed = subprocess.run(["codesign", "--verify", "--strict", str(path)], capture_output=True, text=True)
    if signed.returncode != 0:
        problems.append(f"signature is invalid: {signed.stderr.strip()}")
    return problems


def check(app, vpn=True, inspect=inspect_macho):
    """The reasons `app` is wrong for a build with or without the engine."""
    engine = Path(app) / "Contents/Frameworks" / ENGINE
    strays = [p for p in Path(app).rglob("*") if p.name in (ENGINE, "libiptv_tunnel.so", "iptv_tunnel.dll") and p != engine]
    problems = [f"engine outside Contents/Frameworks: {p}" for p in strays]
    if not vpn:
        return problems + ([f"unexpected {engine}"] if engine.exists() else [])
    if not engine.is_file() or engine.stat().st_size == 0:
        return problems + [f"missing or empty {engine}"]
    return problems + [f"{engine}: {reason}" for reason in inspect(engine)]


def main(arguments):
    if len(arguments) != 1 or not arguments[0].rstrip("/").endswith(".app"):
        raise SystemExit(__doc__)
    vpn = os.environ.get("PATINA_VPN", "1") != "0"
    problems = check(arguments[0], vpn, inspect_macho if sys.platform == "darwin" else lambda path: [])
    if problems:
        raise SystemExit("\n".join(problems))
    print("VPN engine: " + ("bundled" if vpn else "absent, as requested"))


if __name__ == "__main__":
    main(sys.argv[1:])
