#!/usr/bin/env bash
# The macOS app, self-contained: NSH's release runner as an ad hoc signed
# .app (nsh package --target macos), linked against Patina's pinned libmpv
# runtime (tools/mpv-runtime-unix: LGPL-only FFmpeg linked into one
# libmpv.2.dylib, macOS 14 or newer), which tools/bundle-macos.py copies into
# Contents/Frameworks and signs again. Runs on any Apple silicon Mac with
# that macOS; not notarized (tools/ci/package-macos.sh does that when
# signing credentials exist).
# PATINA_MPV_RUNTIME_MANIFEST and PATINA_MPV_RUNTIME_ARCHIVE substitute a
# locally built runtime candidate, still verified by hash.
# Usage: tools/package-macos.sh [output directory, default target/package]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/tools/ci/locked-build-env.sh"
nsh=${NSH:-$root/../nsh-patina/target/release/nsh}
nsh_spec=$nsh
case "$nsh" in
  */*) ;;
  *)
    # Resolve bare command overrides (e.g. NSH=nsh) through PATH before -x.
    nsh=$(type -P "$nsh" 2>/dev/null || true)
    ;;
esac

# Check packaging prerequisites up front so missing tools fail immediately
# instead of after building the release runner (~5 minutes).
# notices.sh runs cargo-about, and audit-runners.sh runs cargo-deny.
if [ -z "$nsh" ] || [ ! -f "$nsh" ] || [ ! -x "$nsh" ]; then
  echo "error: nsh-cli not found at $nsh_spec (run tools/bootstrap.sh or set NSH=...)" >&2
  exit 1
fi
# Packaging runs from the app directory. Anchor both explicit relative paths
# and results returned from relative PATH entries in the caller's directory.
case "$nsh" in
  /*) ;;
  *) nsh="$PWD/$nsh" ;;
esac

has_cargo_tool() {
  # Cargo resolves `cargo <subcommand>` from either PATH or $CARGO_HOME/bin.
  command -v "$1" >/dev/null 2>&1 || [ -x "${CARGO_HOME:-$HOME/.cargo}/bin/$1" ]
}

missing_tools=()
command -v pkg-config >/dev/null 2>&1 || missing_tools+=(pkgconf)
has_cargo_tool cargo-about || missing_tools+=(cargo-about)
has_cargo_tool cargo-deny || missing_tools+=(cargo-deny)
if [ "${#missing_tools[@]}" -gt 0 ]; then
  echo "error: missing macOS packaging prerequisite(s): ${missing_tools[*]}" >&2
  echo "Install pkgconf ('brew install pkgconf') and the pinned Cargo tools:" >&2
  echo "  cargo install cargo-about --version 0.9.3 --features cli --locked" >&2
  echo "  cargo install cargo-deny --version 0.20.2 --locked" >&2
  exit 1
fi

out=$(mkdir -p "${1:-$root/target/package}" && cd "${1:-$root/target/package}" && pwd)
runtime="$root/target/mpv-runtime-macos"
fetch=(--platform macos --destination "$runtime")
[ -z "${PATINA_MPV_RUNTIME_MANIFEST:-}" ] || fetch+=(--manifest "$PATINA_MPV_RUNTIME_MANIFEST")
if [ -z "${PATINA_MPV_RUNTIME_ARCHIVE:-}" ] && [ -z "${PATINA_MPV_RUNTIME_MANIFEST:-}" ]; then
  PATINA_MPV_RUNTIME_ARCHIVE=$(python3 "$root/tools/ci/native_candidates.py" macos)
fi
[ -z "${PATINA_MPV_RUNTIME_ARCHIVE:-}" ] || fetch+=(--archive "$PATINA_MPV_RUNTIME_ARCHIVE")
python3 "$root/tools/mpv-runtime-unix/runtime.py" fetch "${fetch[@]}"
# The app's build script asks pkg-config where libmpv is: the runtime first,
# ahead of any Homebrew mpv on the machine.
export PKG_CONFIG_PATH="$runtime/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
test "$(cd "$(pkg-config --variable=libdir mpv)" && pwd -P)" = "$(cd "$runtime/lib" && pwd -P)"
rm -rf "$out/Patina.app"
# The runtime's libmpv is @rpath/libmpv.2.dylib. NSH builds and runs a helper
# that links it while packaging, and that helper has no rpath; let dyld find
# the runtime there. (Set here, not inherited: macOS drops DYLD_* variables
# when it starts a protected program such as bash. The bundled app gets its
# own rpath, @executable_path/../Frameworks, from tools/bundle-macos.py.)
export DYLD_FALLBACK_LIBRARY_PATH="$runtime/lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
(cd "$root/crates/iptv-app" && PATINA_UPDATE_PACKAGE=dmg "$nsh" package --target macos -o "$out" .)
unset DYLD_FALLBACK_LIBRARY_PATH
bash "$root/tools/ci/notices.sh"
cp "$root/LICENSE" "$out/Patina.app/Contents/Resources/LICENSE"
cp "$root/crates/iptv-app/fonts/OFL.txt" "$out/Patina.app/Contents/Resources/OFL.txt"
cp -R "$root/target/notices" "$out/Patina.app/Contents/Resources/notices"
python3 "$root/tools/ci/macos-sparkle.py" "$out/Patina.app"
# macOS releases include the opt-in VPN engine (off by default). It is built
# as its own library so its BoringSSL never joins SQLCipher's OpenSSL image,
# and bundle-macos.py puts it in Contents/Frameworks and signs it with the app.
export PATINA_VPN=${PATINA_VPN:-1}
bundle=(python3 -I "$root/tools/bundle-macos.py")
if [[ ${PATINA_VPN:-0} == 1 ]]; then
  # Same floor as the mpv runtime, so the engine never raises the app's minimum macOS.
  (cd "$root" && MACOSX_DEPLOYMENT_TARGET=14.0 CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    CARGO_PROFILE_RELEASE_LTO=false \
    "${IPTV_REAL_CARGO:-cargo}" build --locked --release -p iptv-tunnel)
  bundle+=(--engine "${CARGO_TARGET_DIR:-$root/target}/release/libiptv_tunnel.dylib")
fi
"${bundle[@]}" --runtime "$runtime" "$out/Patina.app"
python3 "$root/tools/ci/check-notices.py" "$out/Patina.app" mpv-runtime/components.json
python3 "$root/tools/ci/check-macos-engine.py" "$out/Patina.app"
# Homebrew libraries, if the executable still links any, keep their notices
# and source records (tools/ci/native-sources.py).
if [ -d "$out/Patina.app/Contents/Resources/notices/native" ]; then
  python3 "$root/tools/ci/check-notices.py" "$out/Patina.app" native/components.json
  python3 "$root/tools/ci/check-notices.py" "$out/Patina.app" native/sources.json
fi
codesign --verify --deep --strict "$out/Patina.app"
echo "$out/Patina.app"
