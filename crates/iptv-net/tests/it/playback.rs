//! Real HTTP requests through the same relay used by both player hosts.
#![cfg(debug_assertions)]
use super::support::{Resp, TestServer};
use iptv_net::playback::{PlaybackPolicy, PlaybackRelay};

fn fixture_relay(url: &str, headers: &[(String, String)]) -> PlaybackRelay {
    let _ = rustls::crypto::ring::default_provider().install_default();
    PlaybackRelay::start_with_policy(
        url,
        headers,
        PlaybackPolicy {
            public_only: true,
            allow_private_fixture: true,
            ..PlaybackPolicy::default()
        },
    )
    .unwrap()
}

fn identity() -> Vec<(String, String)> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    ["Authorization", "Cookie", "SN", "X-User-Agent"]
        .into_iter()
        .map(|name| (name.into(), "synthetic-identity".into()))
        .collect()
}

#[tokio::test]
async fn hls_redirect_segments_keys_and_maps_scope_headers_by_exact_origin() {
    let second = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1, 2, 3, 4])).await;
    let external = second.url("/other.ts");
    let to = second.url("/redirected.ts");
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/start.m3u8" => Resp::redirect(302, "/path/list.m3u8"),
        "/path/list.m3u8" => Resp::ok(format!(
            "#EXTM3U\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n\
             #EXT-X-MAP:URI=\"init.mp4\"\n\
             #EXT-X-MEDIA:TYPE=AUDIO,URI=\"{external}\"\n\
             #EXT-X-I-FRAME-STREAM-INF:URI=\"iframes.m3u8\"\n\
             #EXTINF:2,\nsegment.ts\n\
             #EXTINF:2,\nredirect.ts\n\
             #EXTINF:2,\n{external}\n"
        )),
        "/path/redirect.ts" => Resp::redirect(302, &to),
        "/path/iframes.m3u8" => Resp::ok("#EXTM3U\n"),
        _ => Resp::ok(vec![0x47, 0, 1, 2, 3, 4]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/start.m3u8"), &identity());
    let text = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.starts_with("#EXTM3U"));
    let mut urls = Vec::new();
    for line in text.lines() {
        if line.starts_with("http://") {
            urls.push(line.to_owned());
        }
        if let Some((_, rest)) = line.split_once("URI=\"") {
            urls.push(rest.split('"').next().unwrap().to_owned());
        }
    }
    assert_eq!(urls.len(), 7);
    for url in urls {
        assert!(reqwest::get(url).await.unwrap().status().is_success());
    }
    for request in origin.requests() {
        for name in ["authorization", "cookie", "sn", "x-user-agent"] {
            assert_eq!(
                request.header(name),
                Some("synthetic-identity"),
                "{name} {}",
                request.path
            );
        }
    }
    assert_eq!(second.requests().len(), 3);
    for request in second.requests() {
        for name in ["authorization", "cookie", "sn", "x-user-agent"] {
            assert_eq!(request.header(name), None);
        }
    }
}

/// What a playlist or a portal attaches to a stream besides identity: a
/// credential header under a name of its own, and a `Referer` whose path
/// and query hold a session token.
const SCOPED_SECRET: &str = "synthetic-secret";
const SCOPED_REFERER: &str = "https://portal.example.test/watch/42?token=synthetic-secret";

fn scoped() -> Vec<(String, String)> {
    [
        ("User-Agent", "SyntheticPlayer/1.0"),
        ("Accept-Language", "en"),
        ("X-Api-Key", SCOPED_SECRET),
        ("X-Auth-Token", SCOPED_SECRET),
        ("Authorization", "Bearer synthetic-secret"),
        ("Referer", SCOPED_REFERER),
        ("Origin", "https://portal.example.test"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect()
}

/// The stream's own origin gets every header as configured.
fn assert_first_party(request: &super::support::synth::SimRequest) {
    for (name, value) in scoped() {
        assert_eq!(
            request.header(&name),
            Some(value.as_str()),
            "{name} {}",
            request.path
        );
    }
}

/// Another origin gets transport headers, `Origin` and the Referer's origin.
fn assert_third_party(request: &super::support::synth::SimRequest) {
    let path = &request.path;
    for name in ["x-api-key", "x-auth-token", "authorization", "cookie"] {
        assert_eq!(request.header(name), None, "{name} {path}");
    }
    assert_eq!(
        request.header("referer"),
        Some("https://portal.example.test/"),
        "{path}"
    );
    assert_eq!(
        request.header("origin"),
        Some("https://portal.example.test"),
        "{path}"
    );
    assert_eq!(
        request.header("user-agent"),
        Some("SyntheticPlayer/1.0"),
        "{path}"
    );
    assert_eq!(request.header("accept-language"), Some("en"), "{path}");
    for (name, value) in &request.headers {
        assert!(!value.contains(SCOPED_SECRET), "{name} {path}");
    }
}

/// Every relay URL a rewritten manifest names (lines and quoted attributes).
fn relay_urls(relay: &PlaybackRelay, manifest: &str) -> Vec<String> {
    manifest
        .split(['"', '\n', '<', '>'])
        .map(str::trim)
        .filter(|part| relay.owns_url(part))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn hls_segments_keys_and_redirects_on_another_origin_get_no_scoped_headers() {
    let second = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1, 2, 3, 4])).await;
    let (key, segment, redirected) = (
        second.url("/keys/key.bin"),
        second.url("/media/other.ts"),
        second.url("/media/redirected.ts"),
    );
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/live/list.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"{key}\"\n#EXTINF:2,\nsame.ts\n#EXTINF:2,\n{segment}\n#EXTINF:2,\nredirect.ts\n"
        )),
        "/live/redirect.ts" => Resp::redirect(302, &redirected),
        _ => Resp::ok(vec![0x47, 0, 1, 2, 3, 4]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/live/list.m3u8"), &scoped());
    let manifest = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let urls = relay_urls(&relay, &manifest);
    assert_eq!(urls.len(), 4, "{manifest}");
    for url in urls {
        assert!(reqwest::get(url).await.unwrap().status().is_success());
    }
    let first_party = origin.requests();
    assert_eq!(
        first_party
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["/live/list.m3u8", "/live/same.ts", "/live/redirect.ts"]
    );
    first_party.iter().for_each(assert_first_party);
    let mut third_party = second.requests();
    third_party.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        third_party
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["/keys/key.bin", "/media/other.ts", "/media/redirected.ts"]
    );
    third_party.iter().for_each(assert_third_party);
}

#[tokio::test]
async fn extensionless_root_is_observed_only_after_a_validated_mpd() {
    let server = TestServer::http(|request| match request.path.as_str() {
        "/start" => Resp::redirect(302, "/watch"),
        "/watch" => Resp::ok(br#"<MPD><Period/></MPD>"#.to_vec()),
        _ => Resp::ok(br#"<example/>"#.to_vec()),
    })
    .await;
    let relay = fixture_relay(&server.url("/start"), &[]);
    assert!(!relay.observed_dash());
    let response = reqwest::get(relay.url()).await.unwrap();
    assert_eq!(response.headers()["content-type"], "application/dash+xml");
    assert!(relay.observed_dash());

    let invalid = fixture_relay(&server.url("/invalid"), &[]);
    assert!(
        !reqwest::get(invalid.url())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(!invalid.observed_dash());
}

#[tokio::test]
async fn media3_consumes_the_classified_root_on_one_dash_retry() {
    let server = TestServer::http(|_| Resp::ok("<MPD><Period/></MPD>")).await;
    let relay = PlaybackRelay::start_media3(
        &server.url("/watch"),
        &[],
        PlaybackPolicy {
            public_only: false,
            ..PlaybackPolicy::default()
        },
    )
    .unwrap();
    assert!(!relay.prepare_dash_retry());

    let first = reqwest::get(relay.url())
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(relay.prepare_dash_retry());
    let retry = reqwest::get(relay.url())
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(first, retry);
    assert_eq!(server.requests().len(), 1);
    assert!(
        reqwest::get(relay.url())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn a_later_hls_root_clears_the_dash_hint_and_retry_body() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let first = AtomicBool::new(true);
    let server = TestServer::http(move |_| {
        if first.swap(false, Ordering::Relaxed) {
            Resp::ok("<MPD><Period/></MPD>")
        } else {
            Resp::ok("#EXTM3U\n#EXTINF:2,\nsegment.ts\n")
        }
    })
    .await;
    let relay = PlaybackRelay::start_media3(
        &server.url("/watch"),
        &[],
        PlaybackPolicy {
            public_only: false,
            ..PlaybackPolicy::default()
        },
    )
    .unwrap();
    let client = reqwest::Client::new();
    let response = client.get(relay.url()).send().await.unwrap();
    assert_eq!(response.headers()["content-type"], "application/dash+xml");
    assert!(relay.observed_dash());

    let response = client.head(relay.url()).send().await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/vnd.apple.mpegurl"
    );
    assert!(relay.observed_dash());

    let response = client.get(relay.url()).send().await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/vnd.apple.mpegurl"
    );
    assert!(!relay.observed_dash());
    assert!(!relay.prepare_dash_retry());
    assert!(
        client
            .get(relay.url())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .starts_with("#EXTM3U")
    );
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn media3_requires_a_clock_for_live_dash() {
    let server = TestServer::http(|request| {
        let clock = match request.path.as_str() {
            "/clocked.mpd" => r#"<UTCTiming schemeIdUri="urn:mpeg:dash:utc:direct:2014" value="2026-12-03T15:10:00Z"/>"#,
            "/foreign-clock.mpd" => concat!(
                r#"<UTCTiming schemeIdUri="urn:mpeg:dash:utc:direct:2014" value="2026-12-03T15:10:00Z"/>"#,
                r#"<UTCTiming xmlns="urn:example" schemeIdUri="urn:mpeg:dash:utc:ntp:2014" value="synthetic-clock"/>"#,
            ),
            "/prefixed.mpd" => r#"<m:UTCTiming xmlns:m="urn:mpeg:dash:schema:mpd:2011" schemeIdUri="urn:mpeg:dash:utc:direct:2014" value="2026-12-03T15:10:00Z"/>"#,
            _ => "",
        };
        Resp::ok(format!(r#"<MPD type="dynamic"><Period/>{clock}</MPD>"#))
    })
    .await;
    for (path, status) in [
        ("/unclocked.mpd", 502),
        ("/prefixed.mpd", 502),
        ("/foreign-clock.mpd", 502),
        ("/clocked.mpd", 200),
    ] {
        let relay = PlaybackRelay::start_media3(
            &server.url(path),
            &[],
            PlaybackPolicy {
                public_only: false,
                ..PlaybackPolicy::default()
            },
        )
        .unwrap();
        assert_eq!(reqwest::get(relay.url()).await.unwrap().status(), status);
    }
}

#[tokio::test]
async fn dash_clock_routes_are_validated_and_scope_provider_identity() {
    let clock = TestServer::http(|request| {
        assert_eq!(request.path, "/clock");
        Resp::ok("2026-12-03T15:10:00.250Z")
    })
    .await;
    let clock_url = clock.url("/clock");
    let origin = TestServer::http(move |_| {
        Resp::ok(format!(r#"<MPD><UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="{clock_url}"/><Period/></MPD>"#))
    })
    .await;
    let relay = fixture_relay(&origin.url("/manifest.mpd"), &scoped());
    let clock_route = format!("{}dash-clock/{}", relay.prefix(), clock.url("/clock"));
    assert_eq!(reqwest::get(&clock_route).await.unwrap().status(), 404);
    let reply = reqwest::get(relay.url()).await.unwrap();
    assert!(reply.text().await.unwrap().contains(&clock_route));

    let client = reqwest::Client::new();
    assert_eq!(
        client.head(&clock_route).send().await.unwrap().status(),
        404
    );
    let timestamp = client
        .get(&clock_route)
        .header("Range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(timestamp.status(), 200);
    assert_eq!(timestamp.text().await.unwrap(), "2026-12-03T15:10:00.250Z");
    let requests = clock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("range"), None);
    assert_third_party(&requests[0]);
}

#[tokio::test]
async fn dash_resources_on_another_origin_get_no_scoped_headers() {
    let second = TestServer::http(|_| Resp::ok(vec![0, 0, 0, 1])).await;
    let (base, absolute) = (second.url("/cdn/"), second.url("/media/two.m4s"));
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/vod/main.mpd" => Resp::ok(format!(
            "<MPD><Period><AdaptationSet><Representation><SegmentList>\
             <Initialization sourceURL=\"init.mp4\"/><SegmentURL media=\"{absolute}\"/>\
             </SegmentList></Representation><Representation><BaseURL>{base}</BaseURL>\
             <SegmentList><SegmentURL media=\"three.m4s\"/></SegmentList></Representation>\
             </AdaptationSet></Period></MPD>"
        )),
        _ => Resp::ok(vec![0, 0, 0, 1]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/vod/main.mpd"), &scoped());
    let manifest = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(manifest.starts_with("<MPD>"), "{manifest}");
    // The receiver resolves inherited relative links against their own base.
    let local_root = reqwest::Url::parse(relay.url()).unwrap();
    let urls = relay_urls(&relay, &manifest);
    assert_eq!(urls.len(), 3, "{manifest}");
    let cdn = reqwest::Url::parse(urls.iter().find(|url| url.ends_with("/cdn/")).unwrap()).unwrap();
    let absolute = urls.iter().find(|url| url.ends_with("/two.m4s")).unwrap();
    for address in [
        local_root.join("init.mp4").unwrap(),
        cdn.join("three.m4s").unwrap(),
        reqwest::Url::parse(absolute).unwrap(),
    ] {
        assert!(reqwest::get(address).await.unwrap().status().is_success());
    }
    let first_party = origin.requests();
    assert_eq!(
        first_party
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["/vod/main.mpd", "/vod/init.mp4"]
    );
    first_party.iter().for_each(assert_first_party);
    let mut third_party = second.requests();
    third_party.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        third_party
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["/cdn/three.m4s", "/media/two.m4s"]
    );
    third_party.iter().for_each(assert_third_party);
}

#[tokio::test]
async fn a_server_behind_an_extra_root_certificate_plays_as_well_as_it_imports() {
    let (acceptor, der) = super::support::self_signed();
    let origin = TestServer::https(|_| Resp::ok(vec![0x47, 0, 1, 2]), acceptor).await;
    let policy = |extra_roots_der| PlaybackPolicy {
        tunnel: None,
        public_only: true,
        allow_https_downgrade: false,
        extra_roots_der,
        allow_private_fixture: true,
    };
    // Not in the Mozilla roots: the handshake is refused.
    let unknown =
        PlaybackRelay::start_with_policy(&origin.url("/media.ts"), &[], policy(Vec::new()))
            .unwrap();
    assert_eq!(reqwest::get(unknown.url()).await.unwrap().status(), 502);
    assert!(origin.requests().is_empty());

    let trusting =
        PlaybackRelay::start_with_policy(&origin.url("/media.ts"), &[], policy(vec![der])).unwrap();
    let response = reqwest::get(trusting.url()).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0x47, 0, 1, 2]);

    assert!(
        PlaybackRelay::start_with_policy(
            &origin.url("/media.ts"),
            &[],
            policy(vec![b"not der".to_vec()])
        )
        .is_err()
    );
}

#[tokio::test]
async fn https_to_http_redirect_is_refused_by_default_and_allowed_when_opted_in() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (acceptor, der) = super::support::self_signed();
    let http_target = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1, 2])).await;
    let redirect_to = http_target.url("/stream.ts");
    let https_origin =
        TestServer::https(move |_| Resp::redirect(302, &redirect_to), acceptor).await;
    let headers = vec![
        ("User-Agent".into(), "SyntheticPlayer/1.0".into()),
        ("Authorization".into(), "Bearer synthetic-secret".into()),
        ("Cookie".into(), "session=synthetic-cookie".into()),
        ("X-Api-Key".into(), "synthetic-api-key".into()),
        (
            "Referer".into(),
            "https://portal.example.test/watch?token=synthetic".into(),
        ),
    ];

    // Default (off): refused before contacting the plain HTTP target.
    let blocked_policy = PlaybackPolicy {
        tunnel: None,
        public_only: true,
        allow_https_downgrade: false,
        extra_roots_der: vec![der.clone()],
        allow_private_fixture: true,
    };
    let blocked =
        PlaybackRelay::start_with_policy(&https_origin.url("/live.ts"), &headers, blocked_policy)
            .unwrap();
    assert_eq!(reqwest::get(blocked.url()).await.unwrap().status(), 502);
    assert_eq!(
        blocked.take_error_code(),
        Some("ERROR_CODE_HTTPS_DOWNGRADE")
    );
    assert!(http_target.requests().is_empty());

    // Opt-in (on): follows redirect, never forwards auth, cookies, custom secrets or Referer.
    let allowed_policy = PlaybackPolicy {
        tunnel: None,
        public_only: true,
        allow_https_downgrade: true,
        extra_roots_der: vec![der],
        allow_private_fixture: true,
    };
    let allowed =
        PlaybackRelay::start_with_policy(&https_origin.url("/live.ts"), &headers, allowed_policy)
            .unwrap();
    let response = reqwest::get(allowed.url()).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0x47, 0, 1, 2]);
    assert_eq!(allowed.take_error_code(), None);

    let requests = http_target.requests();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert_eq!(req.header("user-agent"), Some("SyntheticPlayer/1.0"));
    assert_eq!(req.header("authorization"), None);
    assert_eq!(req.header("cookie"), None);
    assert_eq!(req.header("x-api-key"), None);
    assert_eq!(req.header("referer"), None);
}

#[tokio::test]
async fn https_hls_redirect_to_http_manifest_serves_http_segments_when_opted_in() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (acceptor, der) = super::support::self_signed();
    let http_target = TestServer::http(|req| match req.path.as_str() {
        "/live/index.m3u8" => Resp::ok("#EXTM3U\n#EXTINF:2,\nseg0.ts\n"),
        "/live/seg0.ts" => Resp::ok(vec![0x47, 0x40, 0x11, 0x10]),
        _ => Resp::status(404),
    })
    .await;
    let redirect_to = http_target.url("/live/index.m3u8");
    let https_origin =
        TestServer::https(move |_| Resp::redirect(302, &redirect_to), acceptor).await;
    let headers = vec![
        ("User-Agent".into(), "SyntheticPlayer/1.0".into()),
        ("Authorization".into(), "Bearer synthetic-secret".into()),
        ("Cookie".into(), "session=synthetic-cookie".into()),
    ];
    let allowed = PlaybackRelay::start_with_policy(
        &https_origin.url("/start.m3u8"),
        &headers,
        PlaybackPolicy {
            tunnel: None,
            public_only: true,
            allow_https_downgrade: true,
            extra_roots_der: vec![der],
            allow_private_fixture: true,
        },
    )
    .unwrap();
    let manifest_resp = reqwest::get(allowed.url()).await.unwrap();
    assert_eq!(manifest_resp.status(), 200);
    let manifest = manifest_resp.text().await.unwrap();
    let segments = relay_urls(&allowed, &manifest);
    assert_eq!(segments.len(), 1);
    let seg_resp = reqwest::get(&segments[0]).await.unwrap();
    assert_eq!(seg_resp.status(), 200);
    assert_eq!(
        seg_resp.bytes().await.unwrap().as_ref(),
        &[0x47, 0x40, 0x11, 0x10]
    );
    assert_eq!(allowed.take_error_code(), None);
    let requests = http_target.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert_eq!(req.header("user-agent"), Some("SyntheticPlayer/1.0"));
        assert_eq!(req.header("authorization"), None);
        assert_eq!(req.header("cookie"), None);
    }
}

/// The Android host refuses any load outside this shape (`RelayGuard.kt`):
/// `http://127.0.0.1:<port>/<hex token>/`, then `key/` for an HLS key, then
/// the absolute `http(s)` address the relay fetches, without dot segments.
#[tokio::test]
async fn relay_addresses_keep_the_shape_the_android_guard_admits() {
    let origin = TestServer::http(|request| match request.path.as_str() {
        "/a/list.m3u8" => Resp::ok("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"../key.bin\"\n#EXT-X-MAP:URI=\"./init.mp4\"\n#EXTINF:2,\n../b/./segment.ts?x=1\n"),
        _ => Resp::ok(vec![0x47, 0, 1, 2, 3, 4]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/a/list.m3u8"), &identity());
    let prefix = relay.prefix();
    let rest = prefix.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.trim_end_matches('/').split_once('/').unwrap();
    assert!(port.parse::<u16>().unwrap() > 0);
    assert!(
        token.len() >= 32
            && token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    let text = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut urls = vec![relay.url().to_owned()];
    for line in text.lines() {
        if line.starts_with("http") {
            urls.push(line.to_owned());
        }
        if let Some((_, rest)) = line.split_once("URI=\"") {
            urls.push(rest.split('"').next().unwrap().to_owned());
        }
    }
    assert_eq!(urls.len(), 4);
    for url in urls {
        let target = url.strip_prefix(prefix).unwrap();
        let target = target.strip_prefix("key/").unwrap_or(target);
        assert!(target.starts_with("http://"), "{target}");
        let path = target["http://".len()..].split(['?', '#']).next().unwrap();
        assert!(path.split('/').all(|s| s != "." && s != ".."), "{target}");
    }
}

#[tokio::test]
async fn relay_preserves_ranges_and_cancels_retired_streams() {
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let started = arrived.clone();
    let origin = TestServer::http(move |request| {
        if request.path == "/slow.ts" {
            started.notify_one();
            return Resp::ok("later").delayed(std::time::Duration::from_secs(20));
        }
        assert_eq!(request.header("range"), Some("bytes=2-4"));
        Resp {
            status: 206,
            ..Resp::ok(vec![0, 1, 2])
        }
        .header("Content-Range", "bytes 2-4/6")
        .header("Accept-Ranges", "bytes")
    })
    .await;
    let relay = fixture_relay(&origin.url("/range.ts"), &identity());
    let response = reqwest::Client::new()
        .get(relay.url())
        .header("Range", "bytes=2-4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["content-range"], "bytes 2-4/6");
    drop(relay);
    let relay = fixture_relay(&origin.url("/slow.ts"), &identity());
    let url = relay.url().to_owned();
    let request = tokio::spawn(async move { reqwest::get(url).await });
    // A connection refused before reaching the upstream would also be an error.
    tokio::time::timeout(std::time::Duration::from_secs(2), arrived.notified())
        .await
        .expect("the slow request must be in flight before retiring the relay");
    drop(relay);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), request)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn oversized_manifest_is_refused_without_exposing_upstream_details() {
    let origin = TestServer::http(|_| {
        Resp::ok([b"#EXTM3U\n#".as_slice(), &vec![b'x'; 2 * 1024 * 1024]].concat())
    })
    .await;
    let relay = fixture_relay(&origin.url("/large.m3u8"), &identity());
    let response = reqwest::get(relay.url()).await.unwrap();
    assert_eq!(response.status(), 502);
    assert_eq!(response.text().await.unwrap(), "Manifest exceeds limit");
}

#[tokio::test]
async fn split_manifest_signature_is_rewritten_and_other_playlists_fail_closed() {
    let origin = TestServer::http(|request| match request.path.as_str() {
        "/split" => Resp::ok(Vec::new()).chunked(
            vec![b"#EX".to_vec(), b"TM3U\n#EXTINF:2,\nrelative.ts\n".to_vec()],
            std::time::Duration::from_millis(5),
        ),
        "/unsafe" => Resp::ok("[playlist]\nFile1=http://127.0.0.1/private\n"),
        "/unicode" => Resp::ok("[playlist]\nTitle1=Cañal\nFile1=http://127.0.0.1/private\n"),
        "/m3u" => Resp::ok("#é\nhttp://127.0.0.1/private\n"),
        "/asx" => Resp::ok("<ASX><ENTRY><REF HREF=\"http://127.0.0.1/private\"/></ENTRY></ASX>"),
        _ => Resp::ok("WEBVTT\n\n00:00.000 --> 00:01.000\nSynthetic caption\n"),
    })
    .await;
    let relay = fixture_relay(&origin.url("/split"), &identity());
    let body = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.starts_with("#EXTM3U"));
    assert!(body.contains("/http://localhost:"));
    assert!(!body.lines().any(|line| line == "relative.ts"));
    for path in ["/unsafe", "/asx", "/unicode", "/m3u"] {
        let relay = fixture_relay(&origin.url(path), &identity());
        assert!(
            !reqwest::get(relay.url())
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert_eq!(
            relay.take_error_code(),
            Some("ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED")
        );
    }
    let relay = fixture_relay(&origin.url("/captions.vtt"), &identity());
    assert!(
        reqwest::get(relay.url())
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .starts_with("WEBVTT")
    );
}

#[tokio::test]
async fn public_content_cannot_reach_local_hosts_and_trust_never_follows_origin_change() {
    let second = TestServer::http(|_| Resp::ok("synthetic")).await;
    let target = second.url("/private");
    let origin = TestServer::http(move |_| Resp::redirect(302, &target)).await;
    let relay = PlaybackRelay::start(&origin.url("/root"), &identity()).unwrap();
    assert_eq!(reqwest::get(relay.url()).await.unwrap().status(), 502);
    assert!(origin.requests().is_empty());
    let trusted = PlaybackRelay::start_with_policy(
        &origin.url("/root"),
        &identity(),
        PlaybackPolicy {
            public_only: false,
            ..PlaybackPolicy::default()
        },
    )
    .unwrap();
    assert_eq!(reqwest::get(trusted.url()).await.unwrap().status(), 502);
    assert_eq!(origin.requests().len(), 1);
    assert!(second.requests().is_empty());
}

/// The transport half of a Stalker portal on a private network: a link the
/// player may open only on public addresses is refused before any request,
/// and one trusted for its own origin (the portal's host) plays, without
/// that trust reaching another private origin.
#[tokio::test]
async fn a_private_stream_plays_only_when_its_own_origin_is_trusted() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let other = TestServer::http(|_| Resp::ok(vec![0x47, 9, 9])).await;
    let elsewhere = other.url("/other.ts");
    let portal = TestServer::http(move |request| match request.path.as_str() {
        "/live/list.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXTINF:2,\nsegment.ts\n#EXTINF:2,\n{elsewhere}\n"
        )),
        _ => Resp::ok(vec![0x47, 0, 1, 2]),
    })
    .await;
    let private = portal
        .url("/live/list.m3u8")
        .replace("localhost", "127.0.0.1");
    let policy = |public_only| PlaybackPolicy {
        public_only,
        ..PlaybackPolicy::default()
    };

    let refused = PlaybackRelay::start_with_policy(&private, &[], policy(true)).unwrap();
    assert_eq!(reqwest::get(refused.url()).await.unwrap().status(), 502);
    assert!(portal.requests().is_empty(), "refused before any request");

    let trusted = PlaybackRelay::start_with_policy(&private, &[], policy(false)).unwrap();
    let manifest = reqwest::get(trusted.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let urls = relay_urls(&trusted, &manifest);
    assert_eq!(urls.len(), 2, "{manifest}");
    let segment = reqwest::get(&urls[0]).await.unwrap();
    assert_eq!(segment.status(), 200);
    assert_eq!(segment.bytes().await.unwrap().as_ref(), &[0x47, 0, 1, 2]);
    assert_eq!(reqwest::get(&urls[1]).await.unwrap().status(), 502);
    assert!(other.requests().is_empty(), "another private origin");
}

#[tokio::test]
async fn rewritten_ranges_are_whole_entities_and_mislabeled_media_still_streams() {
    let origin = TestServer::http(|request| match request.path.as_str() {
        "/ranged.m3u8" if request.header("range").is_some() => Resp {
            status: 206,
            ..Resp::ok("#EXTM3U\n")
        }
        .header("Content-Range", "bytes 0-7/100"),
        "/ranged.m3u8" => Resp::ok("#EXTM3U\n#EXTINF:2,\nsegment.ts\n"),
        "/binary.m3u8" => {
            Resp::ok(vec![0x47, 0, 1, 2]).header("Content-Type", "application/vnd.apple.mpegurl")
        }
        "/refused.m3u8" => Resp {
            status: 403,
            ..Resp::ok("Forbidden: synthetic expired")
        },
        _ => Resp::ok(vec![0, 1, 2]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/ranged.m3u8"), &identity());
    let response = reqwest::Client::new()
        .get(relay.url())
        .header("Range", "bytes=0-")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers().get("content-range").is_none());
    let length: usize = response.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let body = response.text().await.unwrap();
    assert_eq!(length, body.len());
    assert!(body.ends_with("/segment.ts\n"));
    assert_eq!(origin.requests().len(), 2);
    assert_eq!(origin.requests()[1].header("range"), None);
    let relay = fixture_relay(&origin.url("/binary.m3u8"), &identity());
    assert_eq!(
        reqwest::get(relay.url())
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .as_ref(),
        &[0x47, 0, 1, 2]
    );
    let relay = fixture_relay(&origin.url("/refused.m3u8"), &identity());
    assert_eq!(reqwest::get(relay.url()).await.unwrap().status(), 403);
}

#[tokio::test]
async fn url_basic_auth_is_origin_scoped_and_survives_header_updates() {
    let second = TestServer::http(|_| Resp::ok(vec![0, 1, 2])).await;
    let target = second.url("/other.ts");
    let origin = TestServer::http(move |request| {
        if request.path == "/redirect" {
            Resp::redirect(302, &target)
        } else {
            Resp::ok(vec![0, 1, 2])
        }
    })
    .await;
    let url = origin
        .url("/media.ts")
        .replace("http://", "http://demo:synthetic@");
    let relay = fixture_relay(&url, &[]);
    assert!(!relay.url().contains("demo:synthetic"));
    relay
        .update_headers(&[("User-Agent".into(), "Synthetic/1.0".into())])
        .unwrap();
    assert!(
        reqwest::get(relay.url())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        origin.requests()[0]
            .header("authorization")
            .unwrap()
            .starts_with("Basic ")
    );
    let url = origin
        .url("/redirect")
        .replace("http://", "http://demo:synthetic@");
    let relay = fixture_relay(&url, &[]);
    assert!(
        reqwest::get(relay.url())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(second.requests()[0].header("authorization").is_none());
}

#[tokio::test]
async fn response_cookies_persist_only_on_the_exact_origin() {
    let other = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1])).await;
    let external = other.url("/part.ts");
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/start" => Resp::redirect(302, "/list").header("Set-Cookie", "session=synthetic; Path=/"),
        "/list" => Resp::ok(format!(
            "#EXTM3U\n#EXTINF:2,\n/part.ts\n#EXTINF:2,\n{external}\n"
        )),
        _ => Resp::ok(vec![0x47, 0, 1]),
    })
    .await;
    let relay = fixture_relay(
        &origin.url("/start"),
        &[("Cookie".into(), " initial=fixture; ".into())],
    );
    let body = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for url in body.lines().filter(|line| line.starts_with("http://")) {
        assert!(reqwest::get(url).await.unwrap().status().is_success());
    }
    for request in origin.requests().into_iter().skip(1) {
        let cookie = request.header("cookie").unwrap();
        assert!(cookie.contains("initial=fixture"));
        assert!(cookie.contains("session=synthetic"));
    }
    assert_eq!(other.requests().len(), 1);
    assert_eq!(other.requests()[0].header("cookie"), None);
}

#[tokio::test]
async fn later_http_refusal_clears_an_earlier_transport_error() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let refused = Arc::new(AtomicBool::new(false));
    let state = refused.clone();
    let origin = TestServer::http(move |_| {
        if state.load(Ordering::SeqCst) {
            Resp::status(403)
        } else {
            Resp::ok("[playlist]\nFile1=http://localhost/private\n")
        }
    })
    .await;
    let relay = fixture_relay(&origin.url("/stream"), &[]);
    assert_eq!(reqwest::get(relay.url()).await.unwrap().status(), 415);
    // Do not consume the original unsupported-format error: the next upstream
    // response must replace it so the player can report the actual refusal.
    refused.store(true, Ordering::SeqCst);
    assert_eq!(reqwest::get(relay.url()).await.unwrap().status(), 403);
    assert_eq!(relay.take_error_code(), None);
}

#[tokio::test]
async fn head_preserves_media_length_without_a_body() {
    let origin = TestServer::http(|_| Resp::ok(vec![0; 123])).await;
    let relay = fixture_relay(&origin.url("/media.ts"), &[]);
    let response = reqwest::Client::new()
        .head(relay.url())
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["content-length"], "123");
    assert!(response.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn head_describes_the_rewritten_manifest() {
    let origin = TestServer::http(|_| Resp::ok("#EXTM3U\n#EXTINF:2,\npart.ts\n")).await;
    let relay = fixture_relay(&origin.url("/manifest"), &[]);
    let body = reqwest::get(relay.url())
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let head = reqwest::Client::new()
        .head(relay.url())
        .send()
        .await
        .unwrap();
    assert_eq!(head.headers()["content-length"], body.len().to_string());
    assert!(head.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn printable_aes_key_bytes_are_not_mistaken_for_a_playlist() {
    let origin = TestServer::http(|request| match request.path.as_str() {
        "/key" => Resp::ok("0123456789abcdef"),
        _ => Resp::ok("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n"),
    })
    .await;
    let relay = fixture_relay(&origin.url("/manifest"), &[]);
    let body = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let url = body
        .split_once("URI=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let response = reqwest::get(url).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        b"0123456789abcdef"
    );
}

#[tokio::test]
async fn ascii_slice_of_binary_media_keeps_its_original_range() {
    let origin = TestServer::http(|request| {
        if request.header("range").is_some() {
            Resp {
                status: 206,
                ..Resp::ok("ftypisom")
            }
            .header("Content-Range", "bytes 4-11/128")
        } else {
            Resp::ok(vec![0; 128])
        }
    })
    .await;
    let relay = fixture_relay(&origin.url("/media.mp4"), &[]);
    let response = reqwest::Client::new()
        .get(relay.url())
        .header("Range", "bytes=4-11")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["content-range"], "bytes 4-11/128");
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"ftypisom");
}

#[tokio::test]
async fn header_updates_remove_revoked_seeded_cookies() {
    let origin = TestServer::http(|_| Resp::ok(vec![0, 1, 2])).await;
    let relay = fixture_relay(
        &origin.url("/media"),
        &[("Cookie".into(), "a=1; b=2;".into())],
    );
    reqwest::get(relay.url()).await.unwrap();
    relay
        .update_headers(&[("Cookie".into(), "a=3".into())])
        .unwrap();
    reqwest::get(relay.url()).await.unwrap();
    relay.update_headers(&[]).unwrap();
    reqwest::get(relay.url()).await.unwrap();
    let requests = origin.requests();
    assert_eq!(requests[1].header("cookie"), Some("a=3"));
    assert_eq!(requests[2].header("cookie"), None);
}

#[tokio::test]
async fn changed_full_probe_never_authorizes_a_raw_ranged_manifest() {
    let origin = TestServer::http(|request| {
        if request.header("range").is_some() {
            Resp {
                status: 206,
                ..Resp::ok("#EXTM3U\n#EXTINF:2,\nhttp://127.0.0.1/private\n")
            }
            .header("Content-Range", "bytes 0-50/51")
        } else {
            Resp::ok(vec![0; 128])
        }
    })
    .await;
    let relay = fixture_relay(&origin.url("/media"), &[]);
    let response = reqwest::Client::new()
        .get(relay.url())
        .header("Range", "bytes=0-")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0; 128]);
}

#[tokio::test]
async fn failed_full_probe_does_not_prepend_stale_slice_bytes() {
    let origin = TestServer::http(|request| {
        if request.header("range").is_some() {
            Resp {
                status: 206,
                ..Resp::ok("ftypisom")
            }
            .header("Content-Range", "bytes 4-11/128")
        } else {
            Resp {
                status: 403,
                ..Resp::ok("refused")
            }
        }
    })
    .await;
    let relay = fixture_relay(&origin.url("/media"), &[]);
    let response = reqwest::Client::new()
        .get(relay.url())
        .header("Range", "bytes=4-11")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    assert_eq!(response.text().await.unwrap(), "refused");
}

fn partial_playlist() -> Resp {
    let fragment = "#EXTM3U\n#EXTINF:2,\nstale.ts\n";
    Resp {
        status: 206,
        ..Resp::ok(fragment)
    }
    .header(
        "Content-Range",
        &format!("bytes 0-{}/100", fragment.len() - 1),
    )
}

fn assert_whole_playlist_retry(origin: &TestServer) {
    let requests = origin.requests();
    assert_eq!(requests.len(), 2, "one ranged request and one retry");
    assert_eq!(requests[0].path, "/live.m3u8");
    assert_eq!(requests[0].header("range"), Some("bytes=0-"));
    assert_eq!(requests[0].header("if-range"), Some("\"synthetic-etag\""));
    assert_eq!(requests[1].path, "/live.m3u8");
    assert_eq!(requests[1].header("range"), None);
    assert_eq!(requests[1].header("if-range"), None);
}

#[tokio::test]
async fn a_disconnected_whole_playlist_retry_leaves_the_relay_ready_to_recover() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    let recovered = Arc::new(AtomicBool::new(false));
    let origin = TestServer::http({
        let recovered = recovered.clone();
        move |request| match request.path.as_str() {
            "/live.m3u8" if request.header("range").is_some() => partial_playlist(),
            "/live.m3u8" if recovered.load(Ordering::Relaxed) => {
                Resp::ok("#EXTM3U\n#EXTINF:2,\nfresh.ts\n")
            }
            "/live.m3u8" => Resp::disconnect(),
            "/fresh.ts" => Resp::ok(vec![0x47, 0, 1, 2]),
            _ => Resp::status(404),
        }
    })
    .await;
    let relay = fixture_relay(&origin.url("/live.m3u8"), &[]);
    let player = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let response = player
        .get(relay.url())
        .header("Range", "bytes=0-")
        .header("If-Range", "\"synthetic-etag\"")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 502);
    assert!(response.headers().get("content-range").is_none());
    assert_eq!(response.text().await.unwrap(), "Playback request failed");
    assert_whole_playlist_retry(&origin);

    recovered.store(true, Ordering::Relaxed);
    let response = player.get(relay.url()).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(relay.take_error_code(), None);
    let manifest = response.text().await.unwrap();
    assert!(!manifest.contains("stale.ts"));
    let segments = relay_urls(&relay, &manifest);
    let [segment] = segments.as_slice() else {
        panic!("expected exactly one rewritten segment");
    };
    let response = player.get(segment).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0x47, 0, 1, 2]);
    let requests = origin.requests();
    assert_eq!(requests.len(), 4, "one recovery manifest and one segment");
    assert_eq!(requests[2].path, "/live.m3u8");
    assert_eq!(requests[2].header("range"), None);
    assert_eq!(requests[2].header("if-range"), None);
    assert_eq!(requests[3].path, "/fresh.ts");

    #[cfg(feature = "test-support")]
    let retirement = relay.retirement();
    #[cfg(feature = "test-support")]
    assert!(
        !retirement.is_retired(),
        "relay listener must remain active before shutdown"
    );
    tokio::time::timeout(Duration::from_secs(5), relay.shutdown())
        .await
        .expect("the relay shuts down after recovery");
    #[cfg(feature = "test-support")]
    assert!(
        retirement.is_retired(),
        "the retired listener must have closed"
    );
}

#[tokio::test]
async fn a_second_partial_playlist_is_refused_without_forwarding_its_bytes() {
    let origin = TestServer::http(|_| partial_playlist()).await;
    let relay = fixture_relay(&origin.url("/live.m3u8"), &[]);

    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap()
        .get(relay.url())
        .header("Range", "bytes=0-")
        .header("If-Range", "\"synthetic-etag\"")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 502);
    assert!(response.headers().get("content-range").is_none());
    assert_eq!(response.text().await.unwrap(), "Partial manifest refused");
    assert_whole_playlist_retry(&origin);
}

#[tokio::test]
async fn an_external_player_gets_a_generic_failure_for_a_refused_whole_playlist() {
    use std::time::Duration;

    let _ = rustls::crypto::ring::default_provider().install_default();
    let origin = TestServer::http(|request| {
        if request.header("range").is_some() {
            partial_playlist()
        } else {
            Resp {
                status: 503,
                ..Resp::ok("generated upstream session details")
            }
            .header("Retry-After", "60")
        }
    })
    .await;
    let (relay, mut admission) = PlaybackRelay::start_external(
        &origin.url("/live.m3u8"),
        &[],
        PlaybackPolicy {
            allow_private_fixture: true,
            ..PlaybackPolicy::default()
        },
    )
    .unwrap();
    let player_url = relay.url().to_owned();
    let player = tokio::spawn(async move {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(player_url)
            .header("Range", "bytes=0-")
            .header("If-Range", "\"synthetic-etag\"")
            .send()
            .await
            .unwrap()
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(5), admission.connected())
            .await
            .unwrap()
    );
    assert!(admission.allow());
    let response = player.await.unwrap();
    assert_eq!(response.status(), 502);
    assert!(response.headers().get("content-range").is_none());
    assert!(response.headers().get("retry-after").is_none());
    assert_eq!(response.text().await.unwrap(), "Playback request failed");
    assert_whole_playlist_retry(&origin);
}

/// A playlist may set `Origin` to any text (`url|Origin=…`): here a whole
/// address with a token, `null`, and text that names no origin. The
/// stream's own origin gets it as written. Another origin, reached by a
/// redirect or named by the manifest, gets the origin it names or nothing.
#[tokio::test]
async fn an_origin_header_reaches_another_origin_only_as_an_origin() {
    for (given, crossed) in [
        (
            "https://portal.example.test/watch/42?token=synthetic-secret",
            Some("https://portal.example.test"),
        ),
        ("null", None),
        ("synthetic-secret, not an origin", None),
    ] {
        let second = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1, 2, 3, 4])).await;
        let (key, segment, redirected) = (
            second.url("/keys/key.bin"),
            second.url("/media/other.ts"),
            second.url("/media/redirected.ts"),
        );
        let origin = TestServer::http(move |request| match request.path.as_str() {
            "/live/list.m3u8" => Resp::ok(format!(
                "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"{key}\"\n#EXTINF:2,\nsame.ts\n\
                 #EXTINF:2,\n{segment}\n#EXTINF:2,\nredirect.ts\n"
            )),
            "/live/redirect.ts" => Resp::redirect(302, &redirected),
            _ => Resp::ok(vec![0x47, 0, 1, 2, 3, 4]),
        })
        .await;
        let headers = [("Origin".to_owned(), given.to_owned())];
        let relay = fixture_relay(&origin.url("/live/list.m3u8"), &headers);
        let manifest = reqwest::get(relay.url())
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let urls = relay_urls(&relay, &manifest);
        assert_eq!(urls.len(), 4, "{manifest}");
        for url in urls {
            assert!(reqwest::get(url).await.unwrap().status().is_success());
        }
        let first_party = origin.requests();
        assert_eq!(first_party.len(), 3);
        for request in &first_party {
            assert_eq!(request.header("origin"), Some(given), "{}", request.path);
        }
        let third_party = second.requests();
        assert_eq!(third_party.len(), 3, "a key, a segment and a redirect");
        for request in &third_party {
            assert_eq!(
                request.header("origin"),
                crossed,
                "{given} {}",
                request.path
            );
            for (name, value) in &request.headers {
                assert!(
                    !value.contains("synthetic-secret"),
                    "{name} {}",
                    request.path
                );
            }
        }
    }
}

/// What FFmpeg reads as an address and the specification's syntax does not,
/// served by a real relay: an unquoted `URI` is fetched through the relay
/// only, and a playlist with two readings is refused as unsupported.
#[tokio::test]
async fn a_uri_only_some_players_read_is_on_the_relay_or_refuses_the_playlist() {
    let second = TestServer::http(|_| Resp::ok(vec![0, 0, 0, 1])).await;
    let direct = second.url("/direct");
    let served = direct.clone();
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/unquoted.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI={served}/key.bin\n\
             #EXT-X-MAP:URI={served}/init.mp4,BYTERANGE=\"720@0\"\n#EXTINF:2,\nsegment.ts\n"
        )),
        "/nul.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXTINF:2,\n#EXT-X-DISCONTINUITY\0{served}/nul.ts\n"
        )),
        "/escape.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,FOO=\"a\\\",BAR=\",URI={served}/key.bin\n\
             #EXTINF:2,\nsegment.ts\n"
        )),
        "/open.m3u8" => Resp::ok(format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"{served}/key.bin\n#EXTINF:2,\nsegment.ts\n"
        )),
        _ => Resp::ok(vec![0x47, 0, 1, 2]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/unquoted.m3u8"), &[]);
    let manifest = reqwest::get(relay.url())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!manifest.contains(&format!("={direct}")), "{manifest}");
    assert!(
        manifest.contains(&format!(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"{}key/{direct}/key.bin\"",
            relay.prefix()
        )),
        "{manifest}"
    );
    assert!(
        manifest.contains(&format!(
            "#EXT-X-MAP:URI=\"{}{direct}/init.mp4\",BYTERANGE=\"720@0\"",
            relay.prefix()
        )),
        "{manifest}"
    );
    assert!(second.requests().is_empty(), "nothing was fetched yet");
    for url in relay_urls(&relay, &manifest) {
        assert!(reqwest::get(url).await.unwrap().status().is_success());
    }
    let mut fetched: Vec<String> = second.requests().into_iter().map(|r| r.path).collect();
    fetched.sort();
    assert_eq!(fetched, ["/direct/init.mp4", "/direct/key.bin"]);

    for path in ["/nul.m3u8", "/escape.m3u8", "/open.m3u8"] {
        let relay = fixture_relay(&origin.url(path), &[]);
        let response = reqwest::get(relay.url()).await.unwrap();
        assert_eq!(response.status(), 502, "{path}");
        assert_eq!(response.text().await.unwrap(), "Unsupported manifest");
        assert_eq!(
            relay.take_error_code(),
            Some("ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED"),
            "{path}"
        );
    }
    assert_eq!(
        second.requests().len(),
        2,
        "refused playlists fetch nothing"
    );
}

/// One raw exchange with the relay: what it answers to `request`, read to
/// the end of the connection (empty when it closes without an answer).
async fn raw_exchange(relay: &PlaybackRelay, request: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(relay_address(relay))
        .await
        .unwrap();
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let read = socket.read_to_end(&mut answer);
    // A reset counts as closed: the relay drops what it refuses unread.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .expect("the relay answers or closes");
    String::from_utf8_lossy(&answer).into_owned()
}

/// `127.0.0.1:<port>` of the relay.
fn relay_address(relay: &PlaybackRelay) -> String {
    let url = reqwest::Url::parse(relay.url()).unwrap();
    format!("{}:{}", url.host_str().unwrap(), url.port().unwrap())
}

/// Absolute-form requests must name this relay and its capability.
/// Refusing other targets protects this server from acting as an open proxy;
/// it makes no guarantee about requests a player sends elsewhere.
#[tokio::test]
async fn as_a_proxy_the_relay_serves_its_capability_and_nothing_else() {
    let second = TestServer::http(|_| Resp::ok("0123456789abcdef")).await;
    let origin = TestServer::http(|request| match request.path.as_str() {
        "/list.m3u8" => Resp::ok("#EXTM3U\n#EXTINF:2,\nsegment.ts\n"),
        _ => Resp::ok(vec![0x47, 0, 1, 2]),
    })
    .await;
    let relay = fixture_relay(&origin.url("/list.m3u8"), &[]);

    // The request line a proxy receives names the whole address.
    let proxied = raw_exchange(
        &relay,
        &format!("GET {} HTTP/1.1\r\nHost: synthetic\r\n\r\n", relay.url()),
    )
    .await;
    assert!(proxied.starts_with("HTTP/1.1 200 OK\r\n"), "{proxied}");
    let segment = format!("{}{}", relay.prefix(), origin.url("/segment.ts"));
    assert!(proxied.ends_with(&format!("#EXTM3U\n#EXTINF:2,\n{segment}\n")));
    let head = raw_exchange(&relay, &format!("HEAD {segment} HTTP/1.1\r\n\r\n")).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(origin.requests().len(), 2);

    // What a manifest could make a player load by itself.
    let prefix_url = reqwest::Url::parse(relay.prefix()).unwrap();
    let token = prefix_url.path();
    let other_relay = relay.url().replace(&relay_address(&relay), "127.0.0.1:1");
    for request in [
        format!("GET {} HTTP/1.1\r\n\r\n", second.url("/key.bin")),
        format!("HEAD {} HTTP/1.1\r\n\r\n", second.url("/key.bin")),
        format!("CONNECT {} HTTP/1.1\r\n\r\n", second.addr),
        // The capability on another host is not this relay's.
        format!("GET {other_relay} HTTP/1.1\r\n\r\n"),
        format!("GET {}{token} HTTP/1.1\r\n\r\n", second.url("")),
        // Without the capability, or with a wrong one of the right length.
        format!("GET {} HTTP/1.1\r\n\r\n", origin.url("/segment.ts")),
        "GET / HTTP/1.1\r\n\r\n".to_owned(),
        format!(
            "GET /{}/{} HTTP/1.1\r\n\r\n",
            "0".repeat(token.len() - 2),
            origin.url("/segment.ts")
        ),
        "POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n".to_owned(),
    ] {
        assert_eq!(raw_exchange(&relay, &request).await, "", "{request}");
    }
    assert!(second.requests().is_empty(), "no request left the relay");
    assert_eq!(
        origin.requests().len(),
        2,
        "nor reached the stream's server"
    );
}

/// Connections that never show the capability: silent ones, and ones that
/// stop inside the request line. They hold the relay's twelve slots for
/// about a second, not the fifteen a request head may take, and the
/// player's next request is served.
#[tokio::test]
async fn idle_and_half_sent_connections_do_not_keep_the_relay_from_the_player() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let origin = TestServer::http(|_| Resp::ok(vec![0x47, 0, 1, 2])).await;
    let relay = fixture_relay(&origin.url("/media.ts"), &[]);
    let prefix_url = reqwest::Url::parse(relay.prefix()).unwrap();
    let token = prefix_url.path();
    let mut held = Vec::new();
    // Twice the slots: the second dozen waits in the listener's queue.
    for index in 0..24 {
        let mut socket = tokio::net::TcpStream::connect(relay_address(&relay))
            .await
            .unwrap();
        let sent = match index % 3 {
            0 => String::new(),
            1 => "GET /".to_owned(),
            // All of the capability but its last characters.
            _ => format!("GET {}", &token[..token.len() - 4]),
        };
        socket.write_all(sent.as_bytes()).await.unwrap();
        held.push(socket);
    }
    let started = std::time::Instant::now();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        reqwest::get(relay.url()),
    )
    .await
    .expect("the player is served while idle connections are held")
    .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0x47, 0, 1, 2]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "served only after {:?}",
        started.elapsed()
    );
    // Each of them was closed by the relay, unanswered.
    for mut socket in held {
        let mut answer = Vec::new();
        let read = socket.read_to_end(&mut answer);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), read)
            .await
            .expect("the relay closes an idle connection");
        assert!(answer.is_empty());
    }
    assert_eq!(origin.requests().len(), 1);
}

fn cast_dash_relay(
    source: &str,
    headers: &[(String, String)],
) -> (PlaybackRelay, iptv_net::playback::ExternalAdmission) {
    use iptv_net::playback::CastRelayFormat;
    let _ = rustls::crypto::ring::default_provider().install_default();
    PlaybackRelay::start_cast(
        source,
        headers,
        PlaybackPolicy {
            public_only: false,
            allow_private_fixture: true,
            ..PlaybackPolicy::default()
        },
        ([127, 0, 0, 1], 0).into(),
        [127, 0, 0, 1].into(),
        CastRelayFormat::Dash,
    )
    .unwrap()
}

fn manifest_attribute<'a>(manifest: &'a str, attribute: &str) -> &'a str {
    manifest
        .split_once(&format!(" {attribute}=\""))
        .and_then(|(_, remaining)| remaining.split_once('"'))
        .map(|(value, _)| value)
        .unwrap()
}

#[tokio::test]
async fn cast_dash_admits_only_the_selected_peer_and_hides_provider_routes() {
    let headers = identity();
    let clock = TestServer::http(|request| {
        assert_eq!(request.path, "/time");
        assert!(request.header("authorization").is_none());
        Resp::ok("2026-12-03T15:10:00Z")
    })
    .await;
    let clock_url = clock.url("/time");
    let origin = TestServer::http(move |request| match request.path.as_str() {
        "/entry" => Resp::redirect(302, "/manifest/index"),
        "/manifest/index" => Resp::ok(format!(r#"
          <MPD mediaPresentationDuration="PT6S">
            <ProgramInformation moreInformationURL="https://hidden.example.test/"><Title>Generated</Title></ProgramInformation>
            <BaseURL>../assets/</BaseURL>
            <Period><AdaptationSet mimeType="video/mp4">
              <SegmentTemplate initialization="init-$RepresentationID$.mp4?secret=synthetic"
                media="part-$RepresentationID$-$Bandwidth$-$Number%05d$.m4s?secret=synthetic"
                timescale="10" startNumber="4">
                <SegmentTimeline><S t="20" d="20" r="2"/></SegmentTimeline>
              </SegmentTemplate>
              <Representation id="video" bandwidth="32000"><BaseURL>video/</BaseURL></Representation>
            </AdaptationSet></Period>
            <UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="{clock_url}"/>
          </MPD>"#)),
        "/assets/video/part-video-32000-00004.m4s" => {
            assert_eq!(request.header("authorization"), Some("synthetic-identity"));
            match request.header("range") {
                Some("bytes=0-3") => Resp { status: 206, ..Resp::ok([0, 1, 2, 3]) }.header("Content-Range", "bytes 0-3/12"),
                Some("bytes=-4") => Resp { status: 206, ..Resp::ok("tail") }.header("Content-Range", "bytes 8-11/12"),
                None => Resp::ok([0, 1, 2, 3, 4, 5, 6, 7, b't', b'a', b'i', b'l']),
                range => panic!("Unexpected range {range:?}"),
            }
        }
        "/assets/video/part-video-32000-00005.m4s" => match request.header("range") {
            Some("bytes=-4") => Resp { status: 206, ..Resp::ok("MPD>") }.header("Content-Range", "bytes 16-19/20"),
            None => Resp::ok("<MPD><Period/></MPD>"),
            range => panic!("Unexpected range {range:?}"),
        },
        "/assets/video/init-video.mp4" => Resp::ok([0, 1, 2, 3]),
        _ => Resp::status(404),
    }).await;
    let (relay, mut admission) = cast_dash_relay(&origin.url("/entry"), &headers);
    assert!(relay.url().ends_with("/stream.mpd"));
    let client = reqwest::Client::new();
    let preflight = client
        .request(reqwest::Method::OPTIONS, relay.url())
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), 204);
    assert!(!admission.received_request());
    assert!(origin.requests().is_empty());

    use iptv_net::playback::CastRelayFormat;
    let (blocked, blocked_admission) = PlaybackRelay::start_cast(
        &origin.url("/entry"),
        &headers,
        PlaybackPolicy::default(),
        ([127, 0, 0, 1], 0).into(),
        [127, 0, 0, 2].into(),
        CastRelayFormat::Dash,
    )
    .unwrap();
    assert!(client.get(blocked.url()).send().await.is_err());
    assert!(!blocked_admission.received_request());
    assert!(origin.requests().is_empty());
    blocked.shutdown().await;

    let url = relay.url().to_owned();
    let get = tokio::spawn(async move { reqwest::get(url).await.unwrap() });
    assert!(admission.connected().await);
    assert!(origin.requests().is_empty());
    assert!(admission.allow());
    let response = get.await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["Content-Type"], "application/dash+xml");
    let body = response.text().await.unwrap();
    assert!(!body.contains("synthetic") && !body.contains("hidden.example.test"));
    let media = manifest_attribute(&body, "media");
    let initial = manifest_attribute(&body, "initialization");
    let clock_alias = manifest_attribute(&body, "value");
    for alias in [media, initial, clock_alias] {
        assert!(alias.starts_with(relay.prefix()), "{alias}");
    }

    assert_eq!(client.get(initial).send().await.unwrap().status(), 200);
    let denied = client
        .get(media.replace("$Number$", "7"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 404);
    assert_eq!(origin.requests().len(), 3);

    let response = client
        .get(media.replace("$Number$", "4"))
        .header("Range", "bytes=0-3")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["Content-Range"], "bytes 0-3/12");
    assert_eq!(response.bytes().await.unwrap().as_ref(), &[0, 1, 2, 3]);

    let suffix = client
        .get(media.replace("$Number$", "4"))
        .header("Range", "bytes=-4")
        .send()
        .await
        .unwrap();
    assert_eq!(suffix.status(), 206);
    assert_eq!(suffix.headers()["Content-Range"], "bytes 8-11/12");
    assert_eq!(suffix.bytes().await.unwrap().as_ref(), b"tail");
    let disguised = client
        .get(media.replace("$Number$", "5"))
        .header("Range", "bytes=-4")
        .send()
        .await
        .unwrap();
    assert_eq!(disguised.status(), 415);
    assert_eq!(
        client
            .get(clock_alias)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "2026-12-03T15:10:00Z"
    );

    #[cfg(feature = "test-support")]
    let retirement = relay.retirement();
    #[cfg(feature = "test-support")]
    assert!(
        !retirement.is_retired(),
        "relay listener must remain active before shutdown"
    );
    let count = origin.requests().len();
    relay.shutdown().await;
    #[cfg(feature = "test-support")]
    assert!(
        retirement.is_retired(),
        "the retired listener must have closed"
    );
    assert_eq!(origin.requests().len(), count);
}
