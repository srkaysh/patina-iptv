#!/usr/bin/env bash
# Exercise Patina's native route in a disposable Linux network namespace.
# Nothing in the namespace can reach a real resolver, provider or VPN.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $# == 1 && $1 == --proxies ]]; then
    cargo test --locked -p iptv-tunnel --lib --no-run
    binary=--proxies
elif [[ $# == 0 ]]; then
    export LD_LIBRARY_PATH="$PWD/target/mpv-runtime-linux/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    test -s "$PWD/target/mpv-runtime-linux/lib/libmpv.so.2"
    export PATINA_TEST_ENGINE="$PWD/target/debug/libiptv_tunnel.so"
    export PATINA_TEST_PEER="$PWD/experiments/meow-rs/target/release/patina-meow-probe"
    test -x "$PATINA_TEST_PEER"
    cargo build --locked -p iptv-tunnel
    binary=$(cargo test --locked -p iptv-app --features vpn,test-support --lib --no-run --message-format=json |
      python3 -c 'import json,sys
paths = [m["executable"] for m in map(json.loads,sys.stdin)
         if m.get("executable") and m["target"]["name"] == "iptv_app" and m["profile"]["test"]]
assert len(paths) == 1
print(paths[0])')
else
    echo "Usage: $0 [--proxies]" >&2
    exit 2
fi

# Keep all route, interface, resolver and packet-counter changes inside
# unshare. The counters observe packets, they never drop or redirect any.
unshare --user --map-root-user --net --mount --propagation private bash -s -- "$binary" <<'NAMESPACE'
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
ip link set lo up
ip link add first type dummy
ip link add second type dummy
ip link set first up
ip addr add 192.0.2.1/32 dev first
ip addr add 192.0.2.53/32 dev lo
ip addr add 10.73.5.1/32 dev lo
ip -6 addr add 2001:db8::1/128 dev lo nodad
printf 'nameserver 192.0.2.53\noptions attempts:1 timeout:1\n' > "$scratch/resolver"
printf 'hosts: dns\n' > "$scratch/nss"
mount --bind "$scratch/resolver" /etc/resolv.conf
mount --bind "$scratch/nss" /etc/nsswitch.conf
nft -f - <<'RULES'
table inet patina {
    counter dns {}
    counter provider {}
    chain observe {
        type filter hook output priority 0; policy accept;
        meta l4proto { tcp, udp } th dport { 53, 853, 5353 } counter name dns
        tcp dport 8080 counter name provider
    }
}
RULES

# Control probes must reach the same output hook as a leaked request.
python3 - <<'PY'
import socket
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
    sock.sendto(b"synthetic", ("192.0.2.53", 53))
for family, host in [(socket.AF_INET, "10.73.5.1"), (socket.AF_INET6, "2001:db8::1")]:
    with socket.socket(family) as sock:
        sock.settimeout(2)
        sock.connect_ex((host, 8080))
PY
counts() {
    nft -j list counters table inet patina | python3 -c 'import json,sys
c = {r["counter"]["name"]:r["counter"]["packets"] for r in json.load(sys.stdin)["nftables"] if "counter" in r}
print(c["dns"],c["provider"])'
}
[[ $(counts) == "1 2" ]]
nft reset counters table inet patina >/dev/null
if [[ $1 == --proxies ]]; then
    # Route every simulated DNS and HTTP destination back into this
    # namespace so direct packets are observable even without a default route.
    ip route add local default dev lo
    ip -6 route add local default dev lo
    timeout 150 python3 experiments/meow-rs/proxies.py --isolated
else
    export PATINA_TEST_HANDOFF="$scratch/handoff"
    cat > "$PATINA_TEST_HANDOFF" <<'CHANGE'
set -euo pipefail
case "$1" in
    disconnect) ip link del first ;;
    reconnect) ip link set second up; ip addr add 192.0.2.1/32 dev second ;;
    *) exit 2 ;;
esac
CHANGE
    timeout 150 "$1" --exact host::native::credential_key::vpn::control::tests::route_loss_and_locked_restart | tee "$scratch/result"
    grep -q '1 passed' "$scratch/result"
    ip -4 addr show dev second | grep -q '192.0.2.1/32'
fi
observed=$(counts)
printf 'Direct DNS and provider packets: %s\n' "$observed"
[[ $observed == "0 0" ]]
NAMESPACE
