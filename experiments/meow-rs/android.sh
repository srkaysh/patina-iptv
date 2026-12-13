#!/usr/bin/env bash
# Linux host, explicitly selected x86_64 test emulator only.
set -euo pipefail
cd "$(dirname "$0")"
[[ ${ANDROID_SERIAL:-} =~ ^emulator-[0-9]+$ ]] || { echo "Set ANDROID_SERIAL to the test emulator" >&2; exit 1; }
[[ $(adb shell getprop ro.product.cpu.abi | tr -d '\r') == x86_64 ]]
export ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-"$HOME/Android/Sdk/ndk/30.0.16248370"}
export ANDROID_NDK_ROOT=$ANDROID_NDK_HOME ANDROID_NDK=$ANDROID_NDK_HOME
llvm=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64
export PATH=$llvm/bin:$PATH
export AR_x86_64_linux_android=llvm-ar RANLIB_x86_64_linux_android=llvm-ranlib
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=x86_64-linux-android26-clang
export CC_x86_64_linux_android=x86_64-linux-android26-clang
export CXX_x86_64_linux_android=x86_64-linux-android26-clang++
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_linux_android="--sysroot=$llvm/sysroot --target=x86_64-linux-android26"
export CMAKE="$PWD/cmake-android.sh"
cargo +1.99.1 build --locked --target x86_64-linux-android --release --bin patina-meow-probe -j6
if [[ ${1:-} != --library ]]; then
    cargo +1.99.1 build --locked --target x86_64-linux-android --release --features openvpn --example openvpn -j6
fi
(
    dir=$(adb shell 'mktemp -d /data/local/tmp/meow.XXXXXXXX' | tr -d '\r')
    [[ $dir =~ ^/data/local/tmp/meow\.[a-zA-Z0-9]+$ ]]
    trap 'adb shell "rm -rf $dir"' EXIT
    if [[ ${1:-} == --library ]]; then
        libs=${PATINA_TEST_LIB_DIR:-../../hosts/android/app/build/nsh/jniLibs/x86_64}
        local_ip=$(adb shell ip -o -4 addr show scope global | awk 'NR==1 {split($4,a,"/"); print a[1]}')
        [[ $local_ip =~ ^[0-9]+(\.[0-9]+){3}$ ]]
        adb push "$libs/libc++_shared.so" "$libs/libiptv_tunnel.so" \
            target/x86_64-linux-android/release/patina-meow-probe "$dir/"
        timeout 240 adb shell "cd $dir && chmod 700 patina-meow-probe && LD_LIBRARY_PATH=$dir ./patina-meow-probe --library $local_ip"
        exit 0
    fi
    adb push "$llvm/sysroot/usr/lib/x86_64-linux-android/libc++_shared.so" \
        target/x86_64-linux-android/release/patina-meow-probe "$dir/"
    timeout 50 adb shell "cd $dir && chmod 700 patina-meow-probe && LD_LIBRARY_PATH=$dir ./patina-meow-probe"
    timeout 75 adb shell "cd $dir && LD_LIBRARY_PATH=$dir ./patina-meow-probe --service"
)
if [[ ${1:-} != --library ]]; then
    bash openvpn.sh android
fi
