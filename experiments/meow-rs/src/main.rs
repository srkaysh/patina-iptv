//! End-to-end loopback probe. Never accepts a configuration or a remote address.
mod control;
mod fixture;
use control::Profile;
use fixture::{Check, LIMIT, ORIGIN, SAMPLE, media, probe_client, serve};
use iptv_core::vpn::{VpnControl, VpnState};
use iptv_import::BodyStream;
use iptv_net::{FetchErrorKind, NetClient};
use iptv_providers::HttpRequest;
mod peer;
use base64::prelude::*;
use meow_common::{Metadata, Network, ProxyAdapter};
use meow_proxy::{WireGuardAdapter, WireGuardConfig};
use peer::Peer;
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener as AsyncListener, time::timeout};
fn adapter(peer: &Peer) -> Check<WireGuardAdapter> {
    let key = |s: &str| {
        BASE64_STANDARD
            .decode(s)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or("fixture key")
    };
    WireGuardAdapter::new(WireGuardConfig {
        name: "fixture".into(),
        server: Ipv4Addr::LOCALHOST.to_string(),
        port: peer.port(),
        private_key: key(peer.private_key())?,
        public_key: key(peer.public_key())?,
        pre_shared_key: None,
        ip: Some(Ipv4Addr::new(10, 73, 5, 2)),
        ipv6: None,
        allowed_ips: vec![
            "10.73.5.1/32".parse().unwrap(),
            "127.0.0.1/32".parse().unwrap(),
        ],
        reserved: None,
        mtu: 1420,
        udp: true,
        remote_dns_resolve: false,
        persistent_keepalive: 0,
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
    if !matches!(client.fetch(restricted).await,Err(e) if e.kind==FetchErrorKind::InvalidRequest)
        || peer.requests() != 0
    {
        return Err("public-only accepted loopback");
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
            || peer.dns_queries() != sample + 2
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
    media(client, root).await?;
    println!(
        "playback, Cast and recording verified, DNS={} HTTP={}",
        peer.dns_queries(),
        peer.requests()
    );
    if peer.requests() < 10 || peer.dns_queries() != peer.requests() + 1 {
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

#[tokio::main(worker_threads = 2)]
async fn main() -> Check {
    let canary = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "canary")?;
    canary.set_nonblocking(true).map_err(|_| "nonblocking")?;
    let addr = canary.local_addr().map_err(|_| "canary address")?;
    let listener = AsyncListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "bind")?;
    let root = format!("http://{}", listener.local_addr().map_err(|_| "address")?);
    let client = probe_client()?;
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
        res = serve(&listener, async || profile.dial().await) => res,
        res = exercise(&client, &root, &profile, &mut peer, addr) => res,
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
