#!/usr/bin/env bash
# All IP configuration and the OpenVPN server live in a new network namespace.
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD
server=$(command -v openvpn)
mode=${1:-linux}
case "$mode" in
    linux) cargo +1.99.1 build --locked --features openvpn --example openvpn ;;
    android)
        [[ ${ANDROID_SERIAL:-} =~ ^emulator-[0-9]+$ ]] || { echo "Set ANDROID_SERIAL to the test emulator" >&2; exit 1; }
        command -v socat >/dev/null
        runtime="${ANDROID_NDK_HOME:?}/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/x86_64-linux-android/libc++_shared.so"
        ;;
    *) exit 2 ;;
esac
umask 077
dir=$(mktemp -d)
cleanup() {
    if [[ -n ${reverse:-} ]]; then adb reverse --remove "tcp:$reverse" || true; fi
    if [[ ${remote:-} =~ ^/data/local/tmp/meow\.[a-zA-Z0-9]+$ ]]; then
        adb shell "rm -rf $remote" || true
    fi
    if [[ -n ${ns:-} ]]; then
        kill "$ns" 2>/dev/null || true
        wait "$ns" || true
    fi
    rm -rf -- "$dir"
}
trap cleanup EXIT
cd "$dir"
# Allow clock skew between the host and emulator without relaxing certificate checks.
start=$(date -u -d "5 minutes ago" +%Y%m%d%H%M%SZ)
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -keyout ca.key -out ca.crt -not_before "$start" -days 1 -subj /CN=fixtureCA
for name in client server; do
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
        -keyout "$name.key" -out "$name.csr" -subj "/CN=$name.test"
    printf 'extendedKeyUsage=%sAuth\nkeyUsage=digitalSignature,keyAgreement\nsubjectAltName=DNS:%s.test\n' \
        "$name" "$name" > ext
    openssl x509 -req -in "$name.csr" -CA ca.crt -CAkey ca.key -CAcreateserial \
        -not_before "$start" -days 1 -extfile ext -out "$name.crt"
done

# PID namespace teardown also stops the fixture servers on failure or timeout.
unshare --user --map-root-user --net --pid --fork --kill-child \
    bash -seu -- "$root" "$server" "$mode" <<'ISOLATED' &
origin="$1/examples/origin.py"
server=$2
ip link set lo up
ip tuntap add dev tun0 mode tun
ip address add 10.73.5.1/24 dev tun0
ip link set tun0 mtu 1400 up
# This namespace contains only our processes.
port=11940
proto=udp4
if [[ $3 == android ]]; then proto=tcp4-server; fi
python3 "$origin" &
web=$!
"$server" --dev tun0 --mode server --topology subnet --ifconfig-noexec --route-noexec \
    --ifconfig 10.73.5.1 255.255.255.0 --ifconfig-pool 10.73.5.2 10.73.5.3 255.255.255.0 \
    --tun-mtu 1400 --max-clients 1 --local 127.0.0.1 --port "$port" --proto "$proto" \
    --tls-server --ca ca.crt --cert server.crt --key server.key --dh none \
    --push 'topology subnet' --push 'dhcp-option DNS 10.73.5.1' \
    --verb 3 --log server.log --disable-dco --cipher AES-256-GCM --data-ciphers AES-256-GCM &
pid=$!
python3 - "$pid" "$web" <<'PY'
import os, pathlib, sys, time
log = pathlib.Path("server.log")
deadline = time.monotonic() + 5
while not pathlib.Path("origin.ready").exists() or not log.exists() or "Initialization Sequence Completed" not in log.read_text():
    for pid in sys.argv[1:]:
        os.kill(int(pid), 0)
    if time.monotonic() >= deadline:
        sys.exit("OpenVPN fixture did not bind")
    time.sleep(0.01)
PY
# The marker is written only after an authenticated client received the first chunk.
(
    while [[ ! -f interrupt ]]; do sleep 0.01; done
    kill -KILL "$pid"
) &
if [[ $3 == android ]]; then
    # Only encrypted OpenVPN TCP traffic crosses the ADB reverse socket.
    socat UNIX-LISTEN:peer.sock TCP4:127.0.0.1:$port
else
    timeout 40 "$1/target/debug/examples/openvpn" "$port"
fi
# The TCP relay can finish before the shell reaps the server.
test -f interrupt
status=0
wait "$pid" 2>/dev/null || status=$?
test "$status" -eq 137
ISOLATED
ns=$!
if [[ $mode == android ]]; then
    python3 - "$ns" <<'PY'
import os, pathlib, sys, time
deadline = time.monotonic() + 10
while not pathlib.Path("peer.sock").is_socket():
    os.kill(int(sys.argv[1]), 0)
    if time.monotonic() >= deadline:
        sys.exit("OpenVPN socket did not bind")
    time.sleep(0.01)
PY
    reverse=$(adb reverse tcp:0 "localfilesystem:$dir/peer.sock" | tr -d '\r')
    [[ $reverse =~ ^[0-9]+$ ]]
    remote=$(adb shell 'mktemp -d /data/local/tmp/meow.XXXXXXXX' | tr -d '\r')
    [[ $remote =~ ^/data/local/tmp/meow\.[a-zA-Z0-9]+$ ]]
    adb push ca.crt client.crt client.key "$runtime" \
        "$root/target/x86_64-linux-android/release/examples/openvpn" "$remote/"
    timeout 45 adb shell "cd $remote && chmod 700 openvpn && LD_LIBRARY_PATH=$remote ./openvpn $reverse tcp"
fi
wait "$ns"
ns=
grep -q 'VERIFY OK: depth=0, CN=client.test' server.log
