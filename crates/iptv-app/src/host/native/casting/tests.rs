use super::*;

#[test]
fn a_sender_local_ipv6_zone_cannot_escape_into_the_receiver_url() {
    for address in ["[fe80::1%3]:7000", "[fe80::1]:7000", "[fd12::1%5]:7000"] {
        assert_eq!(
            relay_listen_addr(address.parse().unwrap(), 49152),
            Err(Error::AirPlayRelayAddress)
        );
    }
    for (control, expected) in [
        ("192.0.2.10:7000", "192.0.2.10:49152"),
        ("[fd12::1]:7000", "[fd12::1]:49152"),
    ] {
        assert_eq!(
            relay_listen_addr(control.parse().unwrap(), 49152).unwrap(),
            expected.parse().unwrap()
        );
    }
}

#[test]
fn cast_relay_uses_a_fixed_default_or_an_explicit_tcp_port() {
    assert_eq!(configured_relay_port(None), Ok(49152));
    assert_eq!(configured_relay_port(Some(OsStr::new("53317"))), Ok(53317));
    for value in ["", "0", "65536", "abc"] {
        assert_eq!(
            configured_relay_port(Some(OsStr::new(value))),
            Err(Error::Unavailable)
        );
    }
}

#[cfg(all(feature = "test-support", not(target_os = "android")))]
#[tokio::test]
async fn dropping_a_pending_handoff_outside_the_runtime_retires_its_receiver_and_relay() {
    use iptv_cast::test_support::{self, Event};

    let key_pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let receiver = test_support::Receiver::start(
        test_support::Load::Immediate,
        key_pair.cert.der().to_vec(),
        key_pair.key_pair.serialize_der(),
    )
    .await;
    let peer = receiver.address();
    let cast = test_support::sender(peer).unwrap();
    let routes = cast.discover(Duration::from_secs(1)).await.unwrap();
    let Connect::Ready(connection) = cast.connect(&routes.routes()[0]).await.unwrap() else {
        panic!("expected a loopback Chromecast connection");
    };
    let mut handoff = Handoff {
        ready: Some(Ready {
            connection,
            source: PlaySource {
                timeline_offset_ms: 0,
                public_only: false,
                allow_https_downgrade: false,
                url: "http://127.0.0.1:9/generated.m3u8".into(),
                headers: Vec::new(),
            },
            listen: SocketAddr::new(peer.ip(), 0),
            remote: peer,
            protocol: NetworkProtocol::GoogleCast,
            format: CastRelayFormat::Hls,
        }),
        pending: None,
        handle: Handle::current(),
        guard: None,
    };

    let mut loading = handoff.load();
    tokio::select! {
        result = &mut loading => panic!("load returned before the receiver fetched the relay: {result:?}"),
        observed = timeout(Duration::from_secs(5), async {
            while !receiver.events().contains(&Event::Load) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }) => observed.unwrap(),
    }
    drop(loading);

    let pending = handoff.pending.as_ref().unwrap();
    let retirement = pending.relay.retirement();
    assert!(
        !retirement.is_retired(),
        "pending handoff must keep its relay alive until dropped"
    );
    timeout(
        Duration::from_secs(5),
        initial_playback(&mut pending.session.subscribe()),
    )
    .await
    .unwrap()
    .unwrap();

    std::thread::spawn(move || drop(handoff)).join().unwrap();
    // Stopping the media, then closing the receiver application it launched
    // (#460). Wait for the last: asserting at Stop raced the application's
    // close, which follows Stop and often landed before the assertion ran.
    timeout(Duration::from_secs(5), async {
        while !receiver.events().contains(&Event::AppStopped) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        receiver.events(),
        [Event::Load, Event::Stop, Event::AppStopped]
    );
    assert!(
        retirement.is_retired(),
        "dropped handoff must retire its relay listener"
    );
    timeout(Duration::from_secs(5), receiver.finish())
        .await
        .unwrap()
        .unwrap();
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn locally_rejected_loads_release_the_relay_port_before_returning() {
    use iptv_cast::test_support;

    for media in [
        Media::live("invalid media URL"),
        Media::live("http://example.test/generated-without-content-type"),
    ] {
        let key_pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let receiver = test_support::Receiver::start(
            test_support::Load::Immediate,
            key_pair.cert.der().to_vec(),
            key_pair.key_pair.serialize_der(),
        )
        .await;
        let cast = test_support::sender(receiver.address()).unwrap();
        let routes = cast.discover(Duration::from_secs(1)).await.unwrap();
        let Connect::Ready(connection) = cast.connect(&routes.routes()[0]).await.unwrap() else {
            panic!("unexpected pairing for loopback Chromecast");
        };
        let loopback = receiver.address().ip();
        let (relay, gate) = PlaybackRelay::start_cast(
            "http://example.test/generated.m3u8",
            &[],
            Default::default(),
            SocketAddr::new(loopback, 0),
            loopback,
            CastRelayFormat::Hls,
        )
        .unwrap();
        let retirement = relay.retirement();
        assert!(
            !retirement.is_retired(),
            "relay listener must be alive before load submission"
        );
        assert_eq!(
            Pending::submit(connection, relay, gate, media).await.err(),
            Some(Error::Unsupported),
        );
        assert!(
            retirement.is_retired(),
            "returning from a rejected load must retire its relay listener"
        );
        // Nothing was loaded. Retiring the connection, explicitly or by drop,
        // closes the receiver application it launched.
        timeout(Duration::from_secs(5), async {
            while receiver.events().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(receiver.events(), [test_support::Event::AppStopped]);
        timeout(Duration::from_secs(5), receiver.finish())
            .await
            .unwrap()
            .unwrap();
    }
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "current_thread")]
async fn canceled_retirement_and_stop_waiters_share_one_relay_shutdown() {
    use iptv_cast::test_support::{self, Event};
    use std::{future::poll_fn, task::Poll};

    let key_pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let (release, stop) = tokio::sync::oneshot::channel();
    let receiver = test_support::Receiver::start_with_rejected_stop(
        key_pair.cert.der().to_vec(),
        key_pair.key_pair.serialize_der(),
        stop,
    )
    .await;
    let cast = test_support::sender(receiver.address()).unwrap();
    let routes = cast.discover(Duration::from_secs(1)).await.unwrap();
    let Connect::Ready(connection) = cast.connect(&routes.routes()[0]).await.unwrap() else {
        panic!("expected loopback Chromecast connection");
    };
    let loopback = receiver.address().ip();
    let (relay, gate) = PlaybackRelay::start_cast(
        "http://example.test/generated.m3u8",
        &[],
        Default::default(),
        SocketAddr::new(loopback, 0),
        loopback,
        CastRelayFormat::Hls,
    )
    .unwrap();
    let retirement = relay.retirement();
    let media = Media::live(relay.url())
        .unwrap()
        .with_content_type("application/x-mpegURL")
        .unwrap();
    let session = connection.load(media).unwrap();
    timeout(
        Duration::from_secs(5),
        initial_playback(&mut session.subscribe()),
    )
    .await
    .unwrap()
    .unwrap();
    let playing = Arc::new(Playing::new(
        session,
        Some(relay),
        #[cfg(target_os = "android")]
        Arc::default(),
    ));

    let mut joined_retirement = playing.retire();
    poll_fn(|cx| {
        // There is no executor turn between starting shutdown, canceling the
        // waiter, and joining it again. The real listener is still bound.
        let mut abandoned_retirement = playing.retire();
        assert!(abandoned_retirement.as_mut().poll(cx).is_pending());
        drop(abandoned_retirement);
        assert!(joined_retirement.as_mut().poll(cx).is_pending());
        assert!(
            !retirement.is_retired(),
            "relay listener must still be open before retirement finishes"
        );
        Poll::Ready(())
    })
    .await;

    let first = tokio::spawn({
        let playing = playing.clone();
        async move { playing.stop_checked().await }
    });
    timeout(Duration::from_secs(5), joined_retirement)
        .await
        .unwrap();
    assert!(
        retirement.is_retired(),
        "retirement must close the relay listener"
    );
    timeout(Duration::from_secs(5), async {
        while !receiver.events().contains(&Event::Stop) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    // Retirement was joined before even the first STOP reached the receiver.
    assert!(
        retirement.is_retired(),
        "cast relay must already be retired"
    );
    drop(gate);

    let mut second = playing.stop_checked();
    poll_fn(|cx| {
        assert!(second.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert_eq!(playing.state().await, Ok(RemoteState::Loading));
    release.send(()).unwrap();
    assert_eq!(second.await, Err(Error::StopUnconfirmed));
    assert_eq!(playing.stop_checked().await, Err(Error::StopUnconfirmed));
    assert_eq!(playing.state().await, Err(Error::StopUnconfirmed));
    assert_eq!(receiver.events(), [Event::Load, Event::Stop]);
    timeout(Duration::from_secs(5), receiver.finish())
        .await
        .unwrap()
        .unwrap();
}

#[cfg(all(feature = "test-support", any(target_os = "linux", windows)))]
#[tokio::test]
async fn switching_discovery_protocols_retires_the_previous_native_routes() {
    let peer = "127.0.0.1:8009".parse().unwrap();
    let mut sender = Sender::for_loopback(peer);
    let old = sender.discover().await.unwrap().remove(0);
    assert!(sender.route(&old).is_ok());

    // The loopback shortcut pins a single client. Exercise the normal desktop
    // client selection while changing modes, without browsing the network.
    sender.loopback = None;
    sender.configure_airplay(AirPlayMode::Enabled);
    assert!(sender.client().await.unwrap().airplay);
    assert!(matches!(sender.route(&old), Err(Error::Unavailable)));
    // Populate each new client through a synthetic discovery backend so
    // both transitions begin with a selectable route.
    sender.client.lock().await.as_mut().unwrap().cast =
        iptv_cast::test_support::sender(peer).unwrap();
    let enabled = sender.discover().await.unwrap().remove(0);
    assert!(sender.route(&enabled).is_ok());
    sender.configure_airplay(AirPlayMode::Disabled);
    assert!(!sender.client().await.unwrap().airplay);
    assert!(matches!(sender.route(&enabled), Err(Error::Unavailable)));

    sender.client.lock().await.as_mut().unwrap().cast =
        iptv_cast::test_support::sender(peer).unwrap();
    let fresh = sender.discover().await.unwrap().remove(0);
    assert!(sender.route(&fresh).is_ok());
}
