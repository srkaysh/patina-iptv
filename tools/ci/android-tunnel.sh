#!/usr/bin/env bash
# Build the private engine separately so its BoringSSL never links into
# libnsh.so, which already contains SQLCipher's vendored OpenSSL.
set -euo pipefail
cd "$(dirname "$0")/../.."
source tools/ci/android-ndk-env.sh
# boring-sys parses rustfmt-formatted bindgen output (`ERR_LIB_SSL:`) to alias
# ErrLib; without rustfmt, unformatted `ERR_LIB_SSL :` breaks armv7 and x86_64.
# Run rustfmt (not `command -v`) because rustup's shim is on PATH even when the
# component is absent.
"${RUSTFMT:-rustfmt}" --version >/dev/null 2>&1 || {
  echo "android-tunnel.sh: rustfmt component is required to build boring-sys" >&2
  exit 1
}
export PATH="$toolchain:$PATH" ANDROID_NDK_ROOT=$ANDROID_NDK_HOME ANDROID_NDK=$ANDROID_NDK_HOME
export LIBCLANG_PATH="$toolchain/../lib"
export CARGO_PROFILE_RELEASE_OPT_LEVEL=s CARGO_PROFILE_RELEASE_STRIP=symbols
export CARGO_PROFILE_RELEASE_LTO=false
export CMAKE="$PWD/tools/ci/tunnel-cmake.sh"
out=$1
shift
scratch=$(mktemp -d)
trap 'rm -f "$scratch/libc++_shared.so"; rmdir "$scratch"' EXIT
for abi in "$@"; do
  case "$abi" in
    x86_64) target=x86_64-linux-android; triple=$target ;;
    arm64-v8a) target=aarch64-linux-android; triple=$target ;;
    armeabi-v7a) target=armv7-linux-androideabi; triple=armv7a-linux-androideabi ;;
    *) echo "Unsupported native tunnel ABI" >&2; exit 1 ;;
  esac
  suffix=${target//-/_}
  export PATINA_TUNNEL_ABI="$abi"
  export "CARGO_TARGET_${suffix^^}_LINKER=$toolchain/${triple}26-clang"
  export "CXX_$suffix=$toolchain/${triple}26-clang++"
  export "BINDGEN_EXTRA_CLANG_ARGS_$suffix=--sysroot=$toolchain/../sysroot --target=${triple}26"
  "${IPTV_REAL_CARGO:-cargo}" build --locked --release -p iptv-tunnel --target "$target"
  mkdir -p "$out/$abi"
  cp "${CARGO_TARGET_DIR:-target}/$target/release/libiptv_tunnel.so" "$out/$abi/"
  runtime="$toolchain/../sysroot/usr/lib/$target/libc++_shared.so"
  if [[ "$abi" == armeabi-v7a ]]; then
    runtime="$toolchain/../sysroot/usr/lib/arm-linux-androideabi/libc++_shared.so"
  fi
  # Gradle can package the NDK runtime unchanged, including its debug
  # sections. Strip only a private copy and reject conflicting runtimes.
  staged="$out/$abi/libc++_shared.so"
  "$toolchain/llvm-strip" --strip-unneeded -o "$scratch/libc++_shared.so" "$runtime"
  if [[ -f "$staged" ]] && ! cmp -s "$runtime" "$staged"; then
    cmp "$scratch/libc++_shared.so" "$staged"
  else
    cp "$scratch/libc++_shared.so" "$staged"
  fi
done
