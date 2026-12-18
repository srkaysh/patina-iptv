//! End-to-end probe. Every endpoint is bound locally before use.
mod control;
mod fixture;
use control::Profile;
use fixture::{Check, LIMIT, ORIGIN, SAMPLE, media, probe_client, serve};
use iptv_core::vpn::{VpnControl, VpnState};
use iptv_import::BodyStream;
use iptv_net::{NetClient, tunnel::Route};
use iptv_providers::HttpRequest;
#[cfg(unix)]
mod library;
mod peer;

use meow_common::{Metadata, Network, ProxyAdapter};
use meow_proxy::{WireGuardAdapter, WireGuardConfig};
use peer::Peer;
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    time::{Duration, Instant},
};
use tokio::time::timeout;
const FIXTURE: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
fn config(peer: &Peer, local: Ipv4Addr) -> zeroize::Zeroizing<String> {
    // Exercise the same import contract with generated peer keys. The
    // synthetic peer listens on loopback, outside the production format.
    use std::fmt::Write;
    let mut input = zeroize::Zeroizing::new(String::with_capacity(512));
    write!(&mut *input, "[Interface]\nPrivateKey={}\nAddress=10.73.5.2/32\nDNS=10.73.5.1\n[Peer]\nPublicKey={}\nAllowedIPs=0.0.0.0/0\nEndpoint={local}:{}",peer.private_key(), peer.public_key(),peer.port()).unwrap();
    input
}
fn imported(peer: &Peer) -> Check<iptv_net::wireguard::Profile> {
    let profile = iptv_net::wireguard::Profile::parse(config(peer, FIXTURE).as_bytes())
        .map_err(|_| "import")?;
    assert_eq!(profile.dns.as_slice(), &[std::net::IpAddr::V4(ORIGIN)]);
    Ok(profile)
}
fn adapter(peer: &Peer) -> Check<WireGuardAdapter> {
    let profile = imported(peer)?;
    WireGuardAdapter::new(WireGuardConfig {
        name: "fixture".into(),
        server: Ipv4Addr::LOCALHOST.to_string(),
        port: profile.endpoint.port(),
        private_key: *profile.private_key,
        public_key: profile.public_key,
        pre_shared_key: profile.preshared_key.as_deref().copied(),
        ip: Some(profile.ipv4),
        ipv6: profile.ipv6,
        allowed_ips: vec!["0.0.0.0/0".parse().unwrap()],
        reserved: None,
        mtu: profile.mtu,
        udp: true,
        remote_dns_resolve: false,
        persistent_keepalive: profile.keepalive,
        dns: vec![],
    })
    .map_err(|_| "adapter initialization")
}

fn destination(addr: SocketAddr, network: Network) -> Metadata {
    Metadata {
        network,
        dst_port: addr.port(),
        dst_ip: Some(addr.ip()),
        ..Default::default()
    }
}

async fn resolve(tunnel: &WireGuardAdapter) -> Check<Metadata> {
    let addr = (ORIGIN, 53).into();
    let udp = tunnel
        .dial_udp(&destination(addr, Network::Udp))
        .await
        .map_err(|_| "UDP bind")?;
    fixture::verify_dns(udp.as_ref()).await?;
    Ok(destination((ORIGIN, 8080).into(), Network::Tcp))
}

async fn exercise(
    client: &NetClient,
    root: &str,
    route: &Route,
    profile: &Profile,
    peer: &mut Peer,
    canary: SocketAddr,
) -> Check {
    let tunnel = profile.adapter();
    // The initial authenticated DNS response precedes all HTTP requests.
    assert_eq!(peer.dns_queries(), 1);
    let url = format!("{root}/bytes/{SAMPLE}");
    let mut restricted = HttpRequest::get(&url);
    restricted.public_only = true;
    if client.fetch(restricted).await.is_ok() || peer.dns_queries() != 2 || peer.requests() != 0 {
        return Err("restricted DNS was bypassed or private address accepted");
    }
    let domain = Metadata {
        host: "stream.test".into(),
        dst_port: 8080,
        ..Default::default()
    };
    if tunnel.dial_tcp(&domain).await.is_ok() {
        return Err("hostname was accepted");
    }
    for sample in 0..=3 {
        let mut req = HttpRequest::get(&url);
        req.preserve_gzip = sample == 0;
        let start = Instant::now();
        let response = client.fetch(req).await.map_err(|_| "download")?;
        let elapsed = start.elapsed();
        if response.status != 200
            || response.body.len() != SAMPLE
            || response.body.iter().any(|&b| b != 0x5a)
            || peer.requests() != sample + 1
            || peer.dns_queries() != sample + 3
        {
            return Err("download verification");
        }
        if sample > 0 {
            println!(
                "sample={sample} Mbps={:.2}",
                SAMPLE as f64 * 8.0 / elapsed.as_secs_f64() / 1e6
            );
        }
    }
    media(&probe_client(None)?, root, Some(route)).await?;
    println!(
        "playback, Cast and recording verified, DNS={} HTTP={}",
        peer.dns_queries(),
        peer.requests()
    );
    if peer.requests() < 10 || peer.dns_queries() != peer.requests() + 2 {
        return Err("missing tunneled traffic");
    }

    let target = destination(canary, Network::Tcp);
    tokio::select! {
        result = tunnel.dial_tcp(&target) => if result.is_ok() || !peer.saw_canary_syn(canary.port()) {return Err("canary dial")},
        ()=async {while !peer.saw_canary_syn(canary.port()){tokio::time::sleep(Duration::from_millis(10)).await;}}=>{}
    }
    let mut stream = client
        .fetch_stream(HttpRequest::get(format!("{root}/bytes/134217728")))
        .await
        .map_err(|_| "loss setup")?;
    let first = stream
        .body
        .next_chunk()
        .await
        .map_err(|_| "loss read")?
        .ok_or("empty")?;
    if stream.status != 200 || first.is_empty() || first.iter().any(|&b| b != 0x5a) {
        return Err("bad stream");
    }
    peer.stop()?;
    let start = Instant::now();
    while let Ok(chunk) = stream.body.next_chunk().await {
        if chunk.is_none() {
            return Err("truncated transfer succeeded");
        }
    }
    println!(
        "active stream failed after {:?} (6s client read timeout)",
        start.elapsed()
    );
    profile.lost();
    assert_eq!(profile.state(), VpnState::Blocked);
    assert!(profile.dial().await.is_err());
    let deadline = Duration::from_secs(2);
    let (dns, dial) = tokio::join!(
        timeout(deadline, resolve(tunnel)),
        timeout(deadline, tunnel.dial_tcp(&target))
    );
    if matches!(dns, Ok(Ok(_))) || matches!(dial, Ok(Ok(_))) {
        return Err("fresh request after loss");
    }
    println!(
        "after loss: DNS timed out={}, TCP timed out={}",
        dns.is_err(),
        dial.is_err()
    );
    Ok(())
}

// The app test owns the other end of this private socket. No generated
// keys in command arguments, files or console output.
#[cfg(unix)]
fn app_peer() -> Check {
    use std::io::{Read, Write};
    use std::os::{fd::AsFd, unix::net::UnixStream};
    let fd = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|_| "peer control")?;
    let mut control = UnixStream::from(fd);
    control
        .peer_addr()
        .map_err(|_| "expected a private socket")?;
    // Linux gives the peer a documentation address in a private namespace. A host
    // without namespaces, such as macOS, names one of its own non-loopback addresses.
    let local = std::env::var("PATINA_TEST_LOCAL_IPV4")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(FIXTURE);
    let mut peer = Peer::bind(local)?;
    let raw = config(&peer, local);
    control
        .write_all(&(raw.len() as u16).to_be_bytes())
        .and_then(|_| control.write_all(raw.as_bytes()))
        .map_err(|_| "peer profile")?;
    drop(raw);
    loop {
        let mut command = [0];
        control
            .read_exact(&mut command)
            .map_err(|_| "peer command")?;
        match command[0] {
            0 => return peer.stop(),
            1 => peer.offline(true),
            2 => peer.offline(false),
            _ => return Err("peer command"),
        }
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Check {
    #[cfg(unix)]
    if std::env::args().nth(1).as_deref() == Some("--app-peer") {
        return app_peer();
    }
    #[cfg(unix)]
    if std::env::args().nth(1).as_deref() == Some("--library") {
        return library::run().await;
    }
    if std::env::args().nth(1).as_deref() == Some("--service") {
        return service_reconnect().await;
    }
    let canary = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "canary")?;
    canary.set_nonblocking(true).map_err(|_| "nonblocking")?;
    let addr = canary.local_addr().map_err(|_| "canary address")?;
    let route = Route::bind().await.map_err(|_| "bind")?;
    let root = "http://stream.test:8080";
    let client = probe_client(Some(&route))?;
    let mut peer = Peer::start()?;
    let profile = Profile::new(adapter(&peer)?);
    assert_eq!(profile.state(), VpnState::Off);
    assert!(profile.dial().await.is_err());
    assert_eq!(profile.set_enabled(true), VpnState::Connecting);
    assert!(profile.dial().await.is_err());
    timeout(LIMIT, profile.connect())
        .await
        .map_err(|_| "authentication deadline")??;
    assert_eq!(profile.state(), VpnState::Connected);
    let result = tokio::select! {
        res = serve(&route, async || profile.dial().await,async || resolve(profile.adapter()).await.map(drop)) => res,
        res = exercise(&client, root, &route, &profile, &mut peer, addr) => res,
        _ = tokio::time::sleep(LIMIT) => Err("probe deadline"),
    };
    assert_eq!(profile.set_enabled(false), VpnState::Off);
    assert!(profile.dial().await.is_err());
    if !matches!(canary.accept(),Err(e) if e.kind()==ErrorKind::WouldBlock) {
        return Err("direct connection or canary failure");
    }
    result?;
    println!("tunneled SYN verified, direct canary connections=0");
    Ok(())
}

async fn service_reconnect() -> Check {
    let peer = Peer::start()?;
    let mut profile = imported(&peer)?;
    profile.endpoint.set_ip(Ipv4Addr::LOCALHOST.into());
    let service = iptv_tunnel::Service::start(profile)
        .await
        .map_err(|_| "service")?;
    let mut status = service.subscribe();
    let client = probe_client(Some(&service.route()))?;
    let url = "http://stream.test:8080/bytes/4096";
    let fetch = async || {
        let result = client
            .fetch(HttpRequest::get(url))
            .await
            .map_err(|_| "service fetch")?;
        if result.body != vec![0x5a; 4096] {
            return Err("body");
        }
        Ok(())
    };
    let wait = async |rx: &mut tokio::sync::watch::Receiver<VpnState>, state| {
        timeout(LIMIT, rx.wait_for(|s| *s == state))
            .await
            .map_err(|_| "state deadline")?
            .map_err(|_| "service stopped")?;
        println!("service {state:?}");
        Ok::<(), &'static str>(())
    };
    wait(&mut status, VpnState::Connected).await?;
    let mut restricted = HttpRequest::get(url);
    restricted.public_only = true;
    if client.fetch(restricted).await.is_ok() || peer.requests() != 0 {
        return Err("private answer accepted");
    }
    fetch().await?;
    media(
        &probe_client(None)?,
        "http://stream.test:8080",
        Some(&service.route()),
    )
    .await?;
    peer.offline(true);
    wait(&mut status, VpnState::Blocked).await?;
    if client.fetch(HttpRequest::get(url)).await.is_ok() {
        return Err("fail open");
    }
    peer.offline(false);
    wait(&mut status, VpnState::Connected).await?;
    fetch().await?;
    println!("service recovered on existing client");
    Ok(())
}
