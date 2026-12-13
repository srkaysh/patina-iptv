# Meow VPN spike

This disposable workspace tests [#866](https://github.com/teng-lin/patina-iptv/issues/866)
and the original OpenVPN request in [#735](https://github.com/teng-lin/patina-iptv/issues/735).
No application target depends on it. Run from this directory on Linux with
Rust 1.99.1, C/C++ build tools, CMake, Clang and the locked dependencies.

```sh
cargo +1.99.1 fmt --check
cargo +1.99.1 clippy --locked --all-features --all-targets -- -D warnings
cargo +1.99.1 test --locked --all-features
cargo +1.99.1 build --release --locked
timeout 45 target/release/patina-meow-probe
timeout 75 target/release/patina-meow-probe --service
# Also requires OpenVPN 2.7.9, OpenSSL with -not_before, Python 3.11+,
# iproute2, /dev/net/tun and unprivileged user, network and PID namespaces.
bash openvpn.sh
```

For Android, start a disposable x86_64 Android TV emulator. Set
`ANDROID_SERIAL` to its emulator serial, then run `bash android.sh` here.
The script builds both release executables, pushes them and the NDK C++
runtime to temporary directories, runs both probes and cleans up. It requires
the Linux dependencies above plus adb, socat, NDK 30.0.16248370, CMake
3.31.6 and the x86_64-linux-android Rust target. The CMake wrapper selects
the emulator ABI and disables native dependency benchmark checks.

## Results on 2026-12-13

| Fixture | 4 MiB download, DNS, HLS, Cast and recording | Active stream error after interruption | Fresh DNS and TCP |
| --- | --- | --- | --- |
| Linux x86_64 WireGuard | Passed | 6.04 s | Both timed out |
| Android TV API 36 x86_64 WireGuard | Passed | 6.00 s | Both timed out |
| Linux x86_64 OpenVPN over UDP | Passed | 6.00 s | Both timed out |
| Android TV API 36 x86_64 OpenVPN over TCP via ADB | Passed | 3.5 ms | Both failed before deadline |

The six-second HTTP read deadline governs silent loss. Fresh requests have a
two-second test deadline. The TCP case received a transport error and retired
the connected stack immediately. Times start when the client requests the
interruption. These different transports and fixtures cannot establish a
protocol speed ranking. WireGuard's three timed 4 MiB local transfers after
warm-up measured 1792, 1619 and 1773 Mbps on Linux and 1008, 972 and 933 Mbps
in the emulator in the initial runs. An earlier emulator run ranged from 181
to 300 Mbps. Neither represents sustained TV throughput.

## What runs

[Shared checks](src/fixture.rs) exercise the provider and playback clients with
the optional [tunnel route](../../crates/iptv-net/src/tunnel.rs). The client uses
the original synthetic hostname and an authenticated SOCKS5h listener on
loopback. Its local resolver refuses every lookup. The listener accepts only
stream.test on port 8080, verifies the Host header and rejects proxy credentials
on the HTTP request. Each origin dial first sends a fixed DNS A query
over tunneled UDP, checks the exact response and connects to the approved
numeric IP through Meow. Each downloaded byte is verified. Both the playback
relay and receiver-gated Cast relay must own the rewritten HLS segment URL
and deliver eight intact transport packets. Live capture must save those
packets and report the expected network failure at the finite playlist end.
No player or real receiver is involved.

**WireGuard.** The [earlier experiment](https://github.com/teng-lin/patina-iptv/tree/3de0132435acc5488d84615d0566e265131a5523/experiments/clash-rs)
supplied the synthetic peer and media assertions. The peer counted twelve DNS
queries and ten HTTP requests before interruption. Finishing the write half
after sending the GET fixed a ninth-dial failure with all eight peer sockets
in FIN_WAIT_2. The peer observed the numeric canary SYN inside WireGuard.
The host canary received zero connections. The public-only client refused
the private address returned by tunneled DNS before any HTTP request.

**OpenVPN.** [The optional adapter](examples/openvpn.rs) connects
openvpn-connect 0.1.2 external TUN callbacks to meow-wgstack 0.31.2.
[The runner](openvpn.sh) creates an ephemeral CA and inline profile, checks
mutual authentication and runs an OpenVPN 2.7.9 server with a TUN interface
inside a disposable namespace. The client checks the fixed pushed address
and DNS settings. Only packets with the synthetic tunnel source get replies
from the [DNS and HTTP origin](examples/origin.py). The Android client uses
a temporary ADB reverse TCP socket to reach the isolated server. The Linux
client uses UDP inside the namespace. No host routes or Android VPN settings
change. Certificate validity starts five minutes early to tolerate clock skew.

After receiving the first chunk of a 128 MiB response, the client sends a
tunneled UDP marker. The runner kills only the disposable OpenVPN server
and checks its exit status. A shell “Killed” message is expected. The client
must observe a body error, reject or time out new DNS and TCP attempts,
then stop and join the OpenVPN worker. Both runners reject a clean EOF
on the truncated transfer.

## Limits

These are standalone executables. The app now has profile import and a route
parameter for provider and media clients. The [native feature](../../docs/plans/2026-12-13-app-vpn.md) uses a separate engine library. Full device leak checks and physical ARM TV testing remain outstanding. The OpenVPN
fixture handles one synthetic certificate profile and a fixed subnet. It
does not test arbitrary profile import, VPN reconnects or Android UDP.
Only the WireGuard probe includes a direct-connection canary.

## Dependency review

`cargo +1.99.1 deny --locked --all-features --config ../../deny.toml check`
passes bans and fails sources, licenses and advisories. The test peer pulls
the Git dependency boring-noise, curve25519-dalek 4.1.3 (RUSTSEC-2026-0620)
and smoltcp 0.14.0. Meow pulls smoltcp 0.13.1. Only smoltcp 0.13.1 and managed 0.8.0 have reviewed 0BSD exceptions. The test peer also uses smoltcp 0.14.0. OpenVPN adds unmaintained
rustls-pemfile. Cargo can warn about openvpn-connect being used only by the
optional example. No advisory was suppressed. Do not distribute this probe.

## Settings and protocol coverage

The WireGuard fixture implements the same [control](../../crates/iptv-core/src/vpn.rs)
that the Settings switch reads. It starts off, rejects dials before authentication,
and checks a tunneled DNS response before reporting Connected. The harness signals
loss when the active transfer fails. It asserts that the blocked route rejects a
new request, probes the underlying transport separately, then explicitly disables
the profile. Initial authentication and the rejected public-only request account
for the two extra DNS queries before the interrupted transfer.
The fixed fixture has no direct mode. Shipping hosts do not register the fixture.

The optional additional-proxies feature builds VMess, VLESS including Vision,
and Hysteria 2 alongside WireGuard. The Linux and Android TV x86_64 WireGuard
probes passed with these features. The additional-proxies feature also compiles Vision. The app profile parser only accepts basic VLESS over TLS. At upstream tag v0.31.2 the following Linux test selection
passed 190 tests across the three adapters.

```sh
# In this experiment
cargo +1.99.1 run --locked --release --features additional-proxies
# In a separate checkout of meow-rs at v0.31.2
cargo +1.99.1 test --locked -p meow-proxy --no-default-features \
  --features wireguard,vmess,vless,vless-vision,hysteria2 --lib -- \
  vmess:: vless:: hysteria2::
```

## Interoperability checks

The service probe drops and restores its synthetic WireGuard peer. It waits for
Connected, Blocked and Connected on the same service and reuses the HTTP client.

Run `python3 experiments/meow-rs/proxies.py` from the repository root with
sing-box 1.14.9, OpenSSL, iproute2 and unprivileged Linux namespaces available.
Build the locked iptv-tunnel tests first so Cargo can work offline. The script
starts a private loopback network with synthetic TCP and DNS servers. It checks
VMess, VLESS, Hysteria 2, SOCKS5 and HTTP CONNECT over TLS, and six Shadowsocks
methods. A temporary certificate is pinned only by the test. The mock server
rejects every destination except the two test services. Public-shaped IPv4
and IPv6 answers are routed to the same local echo server as the private
answer. Each configuration must reject mixed and empty answers, a public
address that becomes private on the second request and a redirect to a
private destination. The fixture checks A and AAAA counts plus the exact
upstream requests. It then suspends the test-owned sing-box process and waits
for confirmation from the OS. Each of the 11 adapters must report Blocked and
reject a request. After the process resumes, every adapter must authenticate
again and fetch the expected response through the original client.

The ordinary unit suite needs no installed proxy binary. It constructs all
11 adapters and checks that a plaintext response cannot activate the four
TCP profiles requiring TLS, including during the initial handshake.

## App controller and private library

Run from the repository root on Linux with the pinned player runtime installed.
Build the peer first. The test starts it with a private socket for the generated
profile and outage commands. A new network namespace holds only loopback and
a documentation address for the peer. The application uses its own encrypted
profile store, activation marker, route selection and dynamically loaded engine.
The experiment supplies no Rust code to the app binary.

```sh
set -e
export LD_LIBRARY_PATH="$PWD/target/mpv-runtime-linux/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
(cd experiments/meow-rs && cargo build --locked --release)
cargo build --locked -p iptv-tunnel
cargo test --locked -p iptv-app --features vpn,test-support --lib --no-run
export PATINA_TEST_ENGINE="$PWD/target/debug/libiptv_tunnel.so"
export PATINA_TEST_PEER="$PWD/experiments/meow-rs/target/release/patina-meow-probe"
unshare --user --map-root-user --net bash -ec '
    ip link set lo up
    ip addr add 192.0.2.1/32 dev lo
    PATINA_TEST_LOCAL_IPV4=192.0.2.1 cargo test --offline --locked \
        -p iptv-app --features vpn,test-support --lib -- vpn:: vpn_needs_a_profile
'
```

Without the optional peer, the isolated test still verifies that an unreadable
profile blocks old and new playback sessions, ordinary requests and recording
on activation and restart. It checks a local provider listener for direct
connections. The opt-in run also checks the same HTTP client and Media3 relay
across a peer outage, then verifies every recorded packet after recovery.

The opt-in peer run also restarts the protected client in a fresh process
using the same encrypted profile. To count direct packets during this run
and simulate network interface replacement, run from the repository root
with the pinned Linux mpv runtime, Python 3, iproute2, nftables, dummy
interfaces and unprivileged user, mount and network namespaces available.

```sh
(cd experiments/meow-rs && cargo build --locked --release)
bash experiments/meow-rs/egress.sh
```

The isolated network counts deliberate DNS and IPv4/IPv6 provider probes
before resetting its counters. It then observes DNS ports 53, 853 and 5353
and the synthetic provider on TCP port 8080 without filtering packets.
Run `bash experiments/meow-rs/egress.sh --proxies` with the sing-box fixture
prerequisites above to apply the same counters to the proxy outage test.
This mode uses local routes in the private namespace for all simulated
destinations. It needs neither mpv nor the WireGuard peer executable.
Both checks cover the named Linux paths only.

## Paced native library check

On a disposable x86_64 Android TV emulator, set ANDROID_SERIAL and run
`bash android.sh --library` after staging the engine with tools/sync-host.sh.
The peer binds the emulator’s own address and accepts datagrams only from
that address. The probe loads the staged libiptv_tunnel.so, hands it the
listener and control socket, and exercises HLS, Cast relay and recording.
It fetches sixty 4 MiB responses at two-second intervals, checks all bytes,
then simulates a silent peer and verifies blocking and recovery. The pacing
models traffic. Status checks wait on the control socket. Run this separately
from unit tests. Timing depends on the device and has no pass threshold.

For Linux, use the builds from the preceding section. From the repository root,
run the probe in a private network namespace with the trusted local build.

```sh
probe="$PWD/experiments/meow-rs/target/release/patina-meow-probe"
(cd target/debug && unshare --user --map-root-user --net bash -ec '
    ip link set lo up
    ip addr add 192.0.2.1/32 dev lo
    timeout 240 "$0" --library 192.0.2.1
' "$probe")
```

### Physical Android TV result

On 2026-12-13 the 32-bit ARM library on a Chromecast running Android 14
(API 34, about 2 GB RAM) verified 240 MiB in 118.28 seconds. The slowest
4 MiB transfer took 0.35 seconds. After loss the request failed, then
the same client worked again. HLS, Cast relay and recording checks passed
before and after the outage. The library's SHA-256 was
`6a96573739a9541e0ac61af521c9be25c6f813ebf99e81c9312780e31a5e60f0`.
The peer and library ran together on the TV in a temporary directory.
This measures local transport under a paced load. Player decoding,
remote controls, internet throughput and device sleep need separate checks.
