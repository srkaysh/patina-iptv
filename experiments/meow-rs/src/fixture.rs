//! Shared synthetic DNS, HTTP and Patina relay checks.
use iptv_net::{
    NetClient, NetConfig,
    playback::{CastRelayFormat, PlaybackPolicy, PlaybackRelay},
    recording,
    tunnel::Route,
};
use iptv_providers::HttpRequest;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
pub type Check<T = ()> = Result<T, &'static str>;
pub const LIMIT: Duration = Duration::from_secs(30);
pub const SAMPLE: usize = 4 * 1024 * 1024;

fn policy(route: Option<&Route>) -> PlaybackPolicy {
    PlaybackPolicy {
        tunnel: route.cloned(),
        public_only: false,
        ..Default::default()
    }
}

async fn get(client: &NetClient, url: &str) -> Check<Vec<u8>> {
    let response = client
        .fetch(HttpRequest::get(url))
        .await
        .map_err(|_| "fetch failed")?;
    if response.status != 200 {
        return Err("non-200 response");
    }
    Ok(response.body)
}

fn verify_ts(bytes: &[u8]) -> Check {
    if bytes.len() != 8 * 188
        || bytes.chunks(188).any(|packet| {
            packet.len() != 188
                || packet[..4] != [0x47, 0x1f, 0xff, 0x10]
                || packet[4..].iter().any(|&byte| byte != 0x5a)
        })
    {
        return Err("incorrect recording or relay payload");
    }
    Ok(())
}

async fn playback(client: &NetClient, source: &str, cast: bool, route: Option<&Route>) -> Check {
    let (relay, manifest) = if cast {
        let (relay, mut admission) = PlaybackRelay::start_cast(
            source,
            &[],
            policy(route),
            (Ipv4Addr::LOCALHOST, 0).into(),
            Ipv4Addr::LOCALHOST.into(),
            CastRelayFormat::Hls,
        )
        .map_err(|_| "Cast relay startup")?;
        let authorize = async move { admission.connected().await && admission.allow() };
        let (manifest, allowed) = tokio::join!(get(client, relay.url()), authorize);
        if !allowed {
            return Err("Cast admission failed");
        }
        (relay, manifest?)
    } else {
        let relay = PlaybackRelay::start_with_policy(source, &[], policy(route))
            .map_err(|_| "playback relay startup")?;
        let manifest = get(client, relay.url()).await?;
        (relay, manifest)
    };
    let manifest = std::str::from_utf8(&manifest).map_err(|_| "invalid manifest")?;
    let segment = manifest
        .lines()
        .find(|s| !s.is_empty() && !s.starts_with('#'))
        .filter(|s| relay.owns_url(s))
        .ok_or("segment escaped relay")?;
    let data = get(client, segment).await?;
    relay.shutdown().await;
    verify_ts(&data)
}

async fn headers(socket: &mut TcpStream) -> Check<Vec<u8>> {
    let mut buf = [0; 8192];
    let mut n = 0;
    while n < buf.len() {
        let read = socket
            .read(&mut buf[n..])
            .await
            .map_err(|_| "read request")?;
        if read == 0 {
            break;
        }
        n += read;
        if buf[..n].ends_with(b"\r\n\r\n") {
            return Ok(buf[..n].to_vec());
        }
    }
    Err("missing or oversized headers")
}

pub async fn media(client: &NetClient, root: &str, route: Option<&Route>) -> Check {
    let source = format!("{root}/stream.m3u8");
    playback(client, &source, false, route).await?;
    playback(client, &source, true, route).await?;
    let dir = tempfile::tempdir_in(".").map_err(|_| "need a writable working directory")?;
    let file = dir.path().join("recording.ts");
    // Live capture treats ENDLIST as early EOF. Only accept this outcome
    // together with the complete, byte-for-byte recording below.
    let result = recording::capture(&source, &[], policy(route), &file, 1024 * 1024).await;
    if result != Err(recording::Failure::Network) {
        return Err("expected live capture to stop at ENDLIST");
    }
    verify_ts(&std::fs::read(file).map_err(|_| "missing recording")?)
}

pub fn probe_client(route: Option<&Route>) -> Check<NetClient> {
    NetClient::new(NetConfig {
        tunnel: route.cloned(),
        max_redirects: 0,
        read_timeout: Duration::from_secs(6),
        request_timeout: LIMIT,
        allow_files: false,
        ..Default::default()
    })
    .map_err(|_| "client setup")
}

pub const ORIGIN: Ipv4Addr = Ipv4Addr::new(10, 73, 5, 1);
const QUERY: &[u8] = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x06stream\x04test\0\0\x01\0\x01";

pub const PLAYLIST: &[u8] =
    b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n/segment.ts\n#EXT-X-ENDLIST\n";

/// Exact HTTP response allowed through the probe's local media listener.
pub fn media_response(request: &[u8]) -> Option<Vec<u8>> {
    if !request.starts_with(b"GET /stream.m3u8 HTTP/1.1\r\n")
        && !request.starts_with(b"GET /segment.ts HTTP/1.1\r\n")
    {
        return None;
    }
    Some(reply(request)?.0)
}

pub fn reply(request: &[u8]) -> Option<(Vec<u8>, usize)> {
    let line = request.split(|&c| c == b'\r').next()?;
    let path = std::str::from_utf8(line)
        .ok()?
        .strip_prefix("GET ")?
        .strip_suffix(" HTTP/1.1")?;
    let (kind, body, remaining) = match path {
        "/stream.m3u8" => ("application/vnd.apple.mpegurl", PLAYLIST.to_vec(), 0),
        "/segment.ts" => {
            let mut packet = [0x5a; 188];
            packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
            ("video/mp2t", packet.repeat(8), 0)
        }
        _ => {
            let length = path.strip_prefix("/bytes/")?.parse::<usize>().ok()?;
            if length > 128 << 20 {
                return None;
            }
            ("application/octet-stream", vec![], length)
        }
    };
    let len = body.len() + remaining;
    let mut prefix = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\
             Content-Length: {len}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes();
    prefix.extend(body);
    Some((prefix, remaining))
}
pub async fn verify_dns(udp: &dyn meow_common::ProxyPacketConn) -> Check {
    let addr = (ORIGIN, 53).into();
    udp.write_packet(QUERY, &addr)
        .await
        .map_err(|_| "DNS send")?;
    let mut buf = [0; 512];
    let (n, from) = udp.read_packet(&mut buf).await.map_err(|_| "DNS read")?;
    let expected=b"\x12\x34\x81\x80\0\x01\0\x01\0\0\0\0\x06stream\x04test\0\0\x01\0\x01\xc0\x0c\0\x01\0\x01\0\0\0\0\0\x04\x0a\x49\x05\x01";
    if from != addr || &buf[..n] != expected {
        return Err("unexpected DNS response");
    }
    Ok(())
}
// Accept only the synthetic hostname and port. DNS and TCP cross the tunnel.
pub async fn serve(
    route: &Route,
    mut dial: impl AsyncFnMut() -> Check<Box<dyn meow_common::ProxyConn>>,
    mut resolve: impl AsyncFnMut() -> Check,
) -> Check {
    loop {
        let mut downstream = route.accept().await.map_err(|_| "accept")?;
        let policy = route
            .authenticate(&mut downstream)
            .await
            .map_err(|_| "auth")?;
        let expected = b"\x05\x01\x00\x03\x0bstream.test\x1f\x90";
        let mut data = [0; 18];
        downstream
            .read_exact(&mut data)
            .await
            .map_err(|_| "missing CONNECT")?;
        if &data != expected {
            return Err("destination mismatch");
        }
        // verify_dns checks every byte of the reply, including its only A record.
        resolve().await?;
        let target = (ORIGIN, 8080).into();
        if policy.pin(vec![target]).is_err() {
            downstream
                .write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0])
                .await
                .map_err(|_| "deny")?;
            continue;
        }
        let mut upstream = dial().await?;
        downstream
            .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .map_err(|_| "ready")?;
        let request = headers(&mut downstream).await?;
        let text = std::str::from_utf8(&request)
            .map_err(|_| "headers")?
            .to_ascii_lowercase();
        if !text.contains("\r\nhost: stream.test:8080\r\n") || text.contains("proxy-authorization:")
        {
            return Err("host or credential leak");
        }
        let media = media_response(&request);
        if media.is_none()
            && !request.starts_with(b"GET /bytes/4194304 HTTP/1.1\r\n")
            && !request.starts_with(b"GET /bytes/134217728 HTTP/1.1\r\n")
        {
            return Err("unexpected path");
        }
        upstream
            .write_all(&request)
            .await
            .map_err(|_| "send HTTP")?;
        // A single GET has no request body. Finish the write half while reading the reply.
        upstream.shutdown().await.map_err(|_| "finish request")?;
        if let Some(expected) = media {
            let mut reply = vec![0; expected.len()];
            upstream
                .read_exact(&mut reply)
                .await
                .map_err(|_| "short response")?;
            if reply != expected {
                return Err("unexpected media");
            }
            downstream
                .write_all(&reply)
                .await
                .map_err(|_| "send media")?;
        } else {
            tokio::io::copy(&mut upstream, &mut downstream)
                .await
                .map_err(|_| "copy body")?;
        }
    }
}
