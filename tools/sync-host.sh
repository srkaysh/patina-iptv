#!/usr/bin/env bash
# Builds the Rust crate's Android libnsh.so with nsh and copies it, plus the
# app's NSH assets, into the Gradle host (hosts/android/app/build/nsh).
# Usage: tools/sync-host.sh [--release] [--no-build]
# --release: arm64-v8a and armeabi-v7a (ABIS=... to choose), smallest libraries.
# ABIS also limits development builds (default x86_64,arm64-v8a).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/tools/ci/locked-build-env.sh"
app="$root/crates/iptv-app"
nsh=${NSH:-$root/../nsh-patina/target/release/nsh}
out="$root/hosts/android/app/build/nsh"
export JAVA_HOME=${JAVA_HOME:-/usr/lib/jvm/default}
# The Android SDK and NDK locations, and the NDK compiler for C dependencies.
source "$root/tools/ci/android-ndk-env.sh"
# Development builds link fast; `--release` builds the smallest library
# (arm64 only: 44 MB -> 17 MB stripped with these and nsh.json "features").
abis=${ABIS:-x86_64,arm64-v8a}
if [ "${1:-}" = "--release" ]; then
  shift
  abis=${ABIS:-arm64-v8a,armeabi-v7a}
  export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
  export CARGO_PROFILE_RELEASE_OPT_LEVEL=s
  export CARGO_PROFILE_RUNNER_LTO=fat CARGO_PROFILE_RUNNER_CODEGEN_UNITS=1
  export CARGO_PROFILE_RUNNER_OPT_LEVEL=s
fi
export CARGO_PROFILE_RELEASE_LTO=${CARGO_PROFILE_RELEASE_LTO:-thin}
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-16}
export CARGO_PROFILE_RUNNER_LTO=${CARGO_PROFILE_RUNNER_LTO:-$CARGO_PROFILE_RELEASE_LTO}
export CARGO_PROFILE_RUNNER_CODEGEN_UNITS=${CARGO_PROFILE_RUNNER_CODEGEN_UNITS:-$CARGO_PROFILE_RELEASE_CODEGEN_UNITS}

if [ "${1:-}" != "--no-build" ]; then
  # Clear stale native runner outputs so we never copy from an older workspace.
  rm -rf "$app/.nsh/rust-describe/android-rust-release" "$app/.nsh/rust/android-rust-release"
  # x86_64 for emulators; ARM64 and ARMv7 for TV boxes and tablets.
  (cd "$app" && "$nsh" package --target android --abi "$abis")
fi

# Pair the APK and native runner libraries from the same generated workspace.
if [ -d "$app/.nsh/rust-describe/android-rust-release/lib" ]; then
  workspace="$app/.nsh/rust-describe"
else
  workspace="$app/.nsh/rust"
fi
lib="$workspace/android-rust-release/lib"
[ -d "$lib" ] || { echo "no $lib: build the crate first" >&2; exit 1; }
# Newest APK nsh produced; a pattern with no match must not end the script (pipefail).
shopt -s nullglob
apks=("$app"/.nsh/out/*.apk "$workspace"/android/*.apk)
shopt -u nullglob
[ ${#apks[@]} -gt 0 ] || { echo "no APK under $app/.nsh: build the crate first" >&2; exit 1; }
# shellcheck disable=SC2012
apk=$(ls -t "${apks[@]}" | head -1)

rm -rf "$out" && mkdir -p "$out/jniLibs" "$out/assets"
# Only the ABIs this run built: an older build's would ship stale code.
for abi in ${abis//,/ }; do
  [ -f "$lib/$abi/libnsh.so" ] || { echo "no $lib/$abi/libnsh.so" >&2; exit 1; }
  cp -r "$lib/$abi" "$out/jniLibs/"
done
# Only builds opting in to the VPN package carry the engine. The user
# switch still starts off.
if [[ ${PATINA_VPN:-0} == 1 ]]; then
  IFS=, read -ra tunnel_abis <<< "$abis"
  bash "$root/tools/ci/android-tunnel.sh" "$out/jniLibs" "${tunnel_abis[@]}"
  # libc++_shared.so comes from the NDK, outside both dependency inventories.
  mkdir -p "$out/assets/notices"
  cp "$ANDROID_NDK_HOME/NOTICE.toolchain" "$out/assets/notices/NDK-toolchain.txt"
fi
# The app's NSH assets (app.json, images, translations) as nsh packaged them.
(cd "$out/assets" && unzip -q -o "$apk" 'assets/nsh/*' && mv assets/nsh nsh && rmdir assets)
echo "synced from $(basename "$apk"):"
find "$out" -type f | sed "s#$out/##"
