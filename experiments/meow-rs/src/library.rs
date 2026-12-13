//! Exercise the same private library Android packages, including the
//! file-descriptor handoff. Run only with a trusted build in a private folder.
use super::{Check, LIMIT, Peer, Route, SAMPLE, config, media, probe_client};
use iptv_providers::HttpRequest;
use std::{
    net::Ipv4Addr,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

type Entry = extern "C" fn(OwnedFd, OwnedFd);

async fn expect(socket: &mut UnixStream, code: u8) -> Check {
    let state = timeout(LIMIT, socket.read_u8())
        .await
        .map_err(|_| "state deadline")?
        .map_err(|_| "engine exited")?;
    if state != code {
        return Err("unexpected engine state");
    }
    Ok(())
}

pub(super) async fn run() -> Check {
    let local: Ipv4Addr = std::env::args()
        .nth(2)
        .ok_or("need local IPv4")?
        .parse()
        .map_err(|_| "local IPv4")?;
    if local.is_unspecified() || local.is_multicast() || local.is_broadcast() || local.is_loopback()
    {
        return Err("use a local unicast address");
    }
    let peer = Peer::bind(local)?;
    let route = Route::bind().await.map_err(|_| "route")?;
    let (listener, tokens) = route.handoff().map_err(|_| "handoff")?;
    let (mut socket, remote) = UnixStream::pair().map_err(|_| "socket")?;
    let remote = remote.into_std().map_err(|_| "control")?;
    // SAFETY: the probe directory contains our own build of the versioned
    // engine. Retain it for the process lifetime, including TLS destructors.
    let lib =
        unsafe { libloading::Library::new("./libiptv_tunnel.so") }.map_err(|_| "load engine")?;
    let entry = *unsafe { lib.get::<Entry>(b"patina_tunnel_v1\0") }.map_err(|_| "engine symbol")?;
    std::mem::forget(lib);
    let worker = std::thread::spawn(move || entry(listener, remote.into()));
    let raw = config(&peer, local);
    socket.write_all(&*tokens).await.map_err(|_| "tokens")?;
    socket
        .write_u16(raw.len() as u16)
        .await
        .map_err(|_| "length")?;
    socket
        .write_all(raw.as_bytes())
        .await
        .map_err(|_| "profile")?;
    drop(raw);
    expect(&mut socket, 1).await?;
    expect(&mut socket, 2).await?;
    let client = probe_client(Some(&route))?;
    let root = "http://stream.test:8080";
    let request = || HttpRequest::get(format!("{root}/bytes/{SAMPLE}"));
    let segment = async || {
        let reply = client.fetch(request()).await.map_err(|_| "segment")?;
        if reply.status != 200
            || reply.body.len() != SAMPLE
            || reply.body.iter().any(|&b| b != 0x5a)
        {
            return Err("segment mismatch");
        }
        Ok(())
    };
    media(&probe_client(None)?, root, Some(&route)).await?;
    let start = Instant::now();
    let mut slowest = Duration::ZERO;
    // A paced load, not a readiness wait. Request 4 MiB every two seconds.
    let mut cadence = tokio::time::interval(Duration::from_secs(2));
    cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    for _ in 0..60 {
        cadence.tick().await;
        let before = Instant::now();
        segment().await?;
        slowest = slowest.max(before.elapsed());
    }
    println!(
        "240 MiB verified in {:.2}s, slowest transfer {:.2}s",
        start.elapsed().as_secs_f64(),
        slowest.as_secs_f64()
    );
    peer.offline(true);
    expect(&mut socket, 3).await?;
    if client.fetch(request()).await.is_ok() {
        return Err("outage did not block traffic");
    }
    peer.offline(false);
    expect(&mut socket, 2).await?;
    segment().await?;
    media(&probe_client(None)?, root, Some(&route)).await?;
    drop(socket);
    worker.join().map_err(|_| "engine shutdown")?;
    println!("library recovery, HLS, Cast and recording passed");
    Ok(())
}
