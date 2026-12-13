use std::collections::BTreeMap;

use super::*;
use crate::model::{SyncedSource, SyncedWatchHistory};
use crate::nearby::NearbyDevice;

const WAIT: Duration = Duration::from_secs(20);

fn library() -> SyncState {
    let mut state = SyncState::empty();
    state.sources.push(SyncedSource {
        uid: "src-study".to_owned(),
        kind: "m3u".to_owned(),
        name: "Study playlist".to_owned(),
        config: "{}".to_owned(),
        position: 0,
        created_at: 100,
        updated_at: 200,
        epg_url: None,
        epg_url_updated_at: None,
        credentials: BTreeMap::from([(
            "url".to_owned(),
            "https://synthetic.invalid/study.m3u".to_owned(),
        )]),
    });
    state.watch_history.push(SyncedWatchHistory {
        source_uid: "src-study".to_owned(),
        item_id: "ch-1".to_owned(),
        kind: "live".to_owned(),
        watched_at: 1000,
        position_secs: None,
    });
    state
}

struct Sharer {
    ticket: SyncTicket,
    nearby: NearbyDevice,
    events: mpsc::UnboundedReceiver<ShareEvent>,
    cancel: SyncCancel,
    served: tokio::task::JoinHandle<Result<Shared, SyncError>>,
}

impl Sharer {
    async fn start(lifetime: Duration) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        let session = ShareSession::start(
            TransportMode::LoopbackOnly,
            library(),
            SyncScope::ALL,
            "Study PC",
            tx,
        )
        .await
        .unwrap();
        let ticket = session.ticket().clone();
        let (mut nearby, port) = session.announcement().unwrap();
        nearby.direct_addrs = vec![SocketAddr::from(([127, 0, 0, 1], port))];
        let cancel = SyncCancel::new();
        Self {
            ticket,
            nearby,
            events,
            served: tokio::spawn(session.serve(lifetime, cancel.clone())),
            cancel,
        }
    }

    async fn event(&mut self) -> ShareEvent {
        timeout(WAIT, self.events.recv()).await.unwrap().unwrap()
    }

    async fn request(&mut self) -> ImportRequest {
        match self.event().await {
            ShareEvent::Request(request) => request,
            other => panic!("expected a request, got {other:?}"),
        }
    }

    async fn served(self) -> Result<Shared, SyncError> {
        timeout(WAIT, self.served).await.unwrap().unwrap()
    }
}

async fn import_as(
    name: &str,
    source: ImportSource,
    on_code: impl FnOnce(String) + Send,
) -> Result<Import, SyncError> {
    import(
        TransportMode::LoopbackOnly,
        &source,
        name,
        WAIT,
        SyncCancel::new(),
        on_code,
    )
    .await
}

fn no_code(code: String) {
    panic!("a scanned code needs no comparison, got {code}");
}

#[tokio::test]
async fn a_scanned_code_hands_over_the_library_without_questions() {
    let mut sharer = Sharer::start(WAIT).await;
    let scanned = SyncTicket::decode(&sharer.ticket.encode()).unwrap();
    let import = import_as("Phone", ImportSource::Ticket(scanned), no_code)
        .await
        .unwrap();
    assert_eq!(import.device_name, "Study PC");
    assert_eq!(import.scope, SyncScope::ALL);
    assert_eq!(import.state, library());
    assert!(
        !sharer.served.is_finished(),
        "shared only once it is stored"
    );
    import.finish(true).await;
    assert!(matches!(sharer.event().await, ShareEvent::Sending { .. }));
    assert!(
        sharer.events.recv().await.is_none(),
        "never back to waiting"
    );
    assert_eq!(
        sharer.served().await.unwrap(),
        Shared {
            device_name: "Phone".to_owned(),
            counts: SyncCounts {
                playlists: 1,
                favorites: 0,
                history: 1,
            },
        }
    );
}

#[tokio::test]
async fn guide_links_with_logins_stay_when_playlists_do() {
    let scope = SyncScope {
        playlists: false,
        ..SyncScope::ALL
    };
    let mut state = library();
    state
        .channel_overlays
        .push(crate::model::SyncedChannelOverlay {
            source_uid: "src-study".to_owned(),
            channel_id: "ch-1".to_owned(),
            custom_name: None,
            custom_number: None,
            hidden: false,
            blocked: false,
            epg_mode: Some("xmltv".to_owned()),
            epg_source: None,
            epg_feed_url: Some("https://synthetic.invalid/guide?password=synthetic".to_owned()),
            epg_channel: None,
            updated_at: 1,
        });
    let (tx, _events) = mpsc::unbounded_channel();
    let mode = TransportMode::LoopbackOnly;
    let session = ShareSession::start(mode, state, scope, "Study PC", tx)
        .await
        .unwrap();
    assert!(session.offer.state.sources.is_empty());
    assert_eq!(session.offer.state.channel_overlays.len(), 1);
    assert_eq!(session.offer.state.channel_overlays[0].epg_feed_url, None);
    session.close().await;
}

#[tokio::test]
async fn a_nearby_device_gets_the_library_once_approved_against_the_same_number() {
    let mut sharer = Sharer::start(WAIT).await;
    let (tx, shown) = oneshot::channel();
    let importing = tokio::spawn(import_as(
        "Office PC",
        ImportSource::Nearby(sharer.nearby.clone()),
        move |code| tx.send(code).unwrap(),
    ));
    let request = sharer.request().await;
    assert_eq!(request.device_name, "Office PC");
    assert_eq!(request.code.len(), 6);
    assert_eq!(shown.await.unwrap(), request.code);
    assert!(
        !importing.is_finished(),
        "nothing is sent before the answer"
    );
    request.answer.send(true).unwrap();
    let import = importing.await.unwrap().unwrap();
    assert_eq!(import.state, library());
    import.finish(true).await;
    assert_eq!(sharer.served().await.unwrap().device_name, "Office PC");
}

#[tokio::test]
async fn a_declined_device_gets_nothing_and_sharing_goes_on() {
    let mut sharer = Sharer::start(WAIT).await;
    let importing = tokio::spawn(import_as(
        "Stranger",
        ImportSource::Nearby(sharer.nearby.clone()),
        drop,
    ));
    let request = sharer.request().await;

    // One question at a time: a second device is told to come back.
    let second = import_as("Second", ImportSource::Nearby(sharer.nearby.clone()), drop).await;
    assert_eq!(second.err(), Some(SyncError::Refused(Refusal::Busy)));

    request.answer.send(false).unwrap();
    assert_eq!(
        importing.await.unwrap().err(),
        Some(SyncError::Refused(Refusal::Declined))
    );
    assert!(matches!(sharer.event().await, ShareEvent::Waiting));
    let ticket = ImportSource::Ticket(sharer.ticket.clone());
    let import = import_as("Phone", ticket, no_code).await.unwrap();
    assert!(matches!(
        sharer.event().await,
        ShareEvent::Sending { device_name } if device_name == "Phone"
    ));
    import.finish(true).await;
    assert_eq!(sharer.served().await.unwrap().device_name, "Phone");
}

#[tokio::test]
async fn a_request_is_withdrawn_when_its_device_leaves() {
    let mut sharer = Sharer::start(WAIT).await;
    let cancel = SyncCancel::new();
    let source = ImportSource::Nearby(sharer.nearby.clone());
    let importing = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            import(
                TransportMode::LoopbackOnly,
                &source,
                "Office PC",
                WAIT,
                cancel,
                drop,
            )
            .await
            .err()
        }
    });
    let _request = sharer.request().await;
    cancel.cancel();
    assert_eq!(importing.await.unwrap(), Some(SyncError::Canceled));
    assert!(matches!(sharer.event().await, ShareEvent::Waiting));
}

#[tokio::test]
async fn a_wrong_secret_is_refused_and_a_failed_import_can_be_repeated() {
    let mut sharer = Sharer::start(WAIT).await;
    let mut forged = sharer.ticket.clone();
    forged.token[0] ^= 0xFF;
    let refused = import_as("Intruder", ImportSource::Ticket(forged), no_code).await;
    assert_eq!(
        refused.err(),
        Some(SyncError::Refused(Refusal::Unauthorized))
    );

    let source = ImportSource::Ticket(sharer.ticket.clone());
    let unsaved = import_as("Phone", source.clone(), no_code).await.unwrap();
    unsaved.finish(false).await;
    assert!(matches!(sharer.event().await, ShareEvent::Sending { .. }));
    assert!(matches!(sharer.event().await, ShareEvent::Waiting));
    let import = import_as("Phone", source, no_code).await.unwrap();
    import.finish(true).await;
    assert!(sharer.served().await.is_ok());
}

#[tokio::test]
async fn strangers_cannot_force_large_frames_or_end_the_session() {
    let sharer = Sharer::start(WAIT).await;
    let source = ImportSource::Ticket(sharer.ticket.clone());
    let stranger = bind(TransportMode::LoopbackOnly, false).await.unwrap();
    let connection = stranger
        .connect(source.address().unwrap(), SYNC_ALPN)
        .await
        .unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    send.write_all(&(10u32 * 1024 * 1024).to_be_bytes())
        .await
        .unwrap();
    let import = import_as("Phone", source, no_code).await.unwrap();
    import.finish(true).await;
    assert!(sharer.served().await.is_ok());
    stranger.close().await;

    // Directly prove `read_msg` rejects an oversized length header on a stream
    // that stays open (not merely because the peer closed the connection).
    let receiver = bind(TransportMode::LoopbackOnly, true).await.unwrap();
    let sender = bind(TransportMode::LoopbackOnly, false).await.unwrap();
    let addr = receiver.addr();
    let accept = tokio::spawn(async move {
        let incoming = receiver.accept().await.unwrap();
        let connection = incoming.await.unwrap();
        let (_send, mut recv) = connection.accept_bi().await.unwrap();
        let Err(err) = read_msg(&mut recv, MAX_CONTROL_FRAME_BYTES).await else {
            panic!("oversized length header must be rejected");
        };
        receiver.close().await;
        err
    });
    let connection = sender.connect(addr, SYNC_ALPN).await.unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    send.write_all(&(10u32 * 1024 * 1024).to_be_bytes())
        .await
        .unwrap();
    // Keep `send` open until `read_msg` rejects the header.
    let err = timeout(WAIT, accept)
        .await
        .expect("read_msg must reject oversized header without waiting for stream close")
        .unwrap();
    assert!(
        matches!(
            err,
            SyncError::Protocol("incoming sync message exceeds size limit")
        ),
        "expected size-limit protocol error on open stream, got {err:?}"
    );
    drop(send);
    sender.close().await;
}

/// Asks over and over, keeping its side of the exchange or not, and leaves
/// each time; how many numbers it saw before it was refused.
async fn numbers_seen(sharer: &Sharer, reveals: bool) -> usize {
    let source = ImportSource::Nearby(sharer.nearby.clone());
    let stranger = bind(TransportMode::LoopbackOnly, false).await.unwrap();
    let nonce = [7; 32];
    let mut seen = 0;
    loop {
        let hello = WireMessage::Hello {
            version: WIRE_VERSION,
            device_name: "Stranger".to_owned(),
            auth: AuthProof::Ask {
                commitment: *blake3::hash(&nonce).as_bytes(),
            },
        };
        let address = source.address().unwrap();
        let (connection, mut send, mut recv) = dial(&stranger, address, &hello).await.unwrap();
        match read_control(&mut recv).await.unwrap() {
            WireMessage::Challenge { .. } => seen += 1,
            WireMessage::Refused(Refusal::Busy) => break,
            _ => panic!("neither a challenge nor busy"),
        }
        assert!(seen <= MAX_ASKS_DROPPED, "no limit");
        if reveals {
            let reveal = WireMessage::Reveal { nonce };
            write_control(&mut send, &reveal).await.unwrap();
            flush(&mut send).await;
        }
        connection.close(0u8.into(), b"");
    }
    stranger.close().await;
    seen
}

#[tokio::test]
async fn a_device_cannot_look_at_numbers_until_one_suits_it() {
    for reveals in [false, true] {
        let sharer = Sharer::start(WAIT).await;
        assert_eq!(numbers_seen(&sharer, reveals).await, MAX_ASKS_DROPPED);

        // The code still works.
        let source = ImportSource::Ticket(sharer.ticket.clone());
        let import = loop {
            match import_as("Phone", source.clone(), no_code).await {
                Ok(import) => break import,
                // The stranger's last ask is just being withdrawn.
                Err(SyncError::Refused(Refusal::Busy)) => tokio::task::yield_now().await,
                Err(err) => panic!("{err}"),
            }
        };
        import.finish(true).await;
        assert!(sharer.served().await.is_ok());
    }
}

#[tokio::test]
async fn asking_while_another_request_waits_counts_too() {
    let mut sharer = Sharer::start(WAIT).await;
    let source = ImportSource::Nearby(sharer.nearby.clone());
    let importing = tokio::spawn(import_as("Office PC", source, drop));
    let request = sharer.request().await;
    assert_eq!(numbers_seen(&sharer, true).await, MAX_ASKS_DROPPED - 1);
    request.answer.send(false).unwrap();
    assert!(importing.await.unwrap().is_err());
    assert!(matches!(sharer.event().await, ShareEvent::Waiting));

    // The answer gave its try back; the refused ask took none.
    let source = ImportSource::Nearby(sharer.nearby.clone());
    let importing = tokio::spawn(import_as("Office PC", source, drop));
    sharer.request().await.answer.send(true).unwrap();
    importing.await.unwrap().unwrap().finish(true).await;
    assert!(sharer.served().await.is_ok());
}

#[tokio::test]
async fn expiry_lets_a_device_that_is_being_served_finish() {
    let lifetime = Duration::from_secs(4);
    let mut sharer = Sharer::start(lifetime).await;
    let started = tokio::time::Instant::now();
    let source = ImportSource::Nearby(sharer.nearby.clone());
    let importing = tokio::spawn(import_as("Office PC", source, drop));
    let request = sharer.request().await;
    tokio::time::sleep_until(started + lifetime + Duration::from_secs(1)).await;
    request.answer.send(true).unwrap();
    let import = importing.await.unwrap().unwrap();
    import.finish(true).await;
    assert_eq!(sharer.served().await.unwrap().device_name, "Office PC");
}

#[tokio::test]
async fn sharing_ends_when_canceled_or_expired() {
    let sharer = Sharer::start(WAIT).await;
    sharer.cancel.cancel();
    assert_eq!(sharer.served().await, Err(SyncError::Canceled));
    let sharer = Sharer::start(Duration::from_millis(1)).await;
    assert_eq!(sharer.served().await, Err(SyncError::Timeout));
}

#[test]
fn both_numbers_depend_on_every_key_and_nonce() {
    let code = |parts: [u8; 4]| {
        let [a, b, c, d] = parts.map(|byte| [byte; 32]);
        comparison_code(&a, &b, &c, &d)
    };
    let base = code([1, 2, 3, 4]);
    assert_eq!(base, code([1, 2, 3, 4]));
    assert!(base.len() == 6 && base.bytes().all(|b| b.is_ascii_digit()));
    for changed in [
        [9, 2, 3, 4],
        [1, 9, 3, 4],
        [1, 2, 9, 4],
        [1, 2, 3, 9],
        [2, 1, 4, 3],
    ] {
        assert_ne!(base, code(changed));
    }
}

#[test]
fn the_code_carries_private_addresses_first_and_few_ipv6_ones() {
    let addrs = [
        "[2001:db8::1]:1",
        "[2001:db8::2]:1",
        "[2001:db8::3]:1",
        "[fe80::1]:1",
        "203.0.113.9:1",
        "0.0.0.0:1",
        "169.254.1.1:1",
        "192.168.1.20:1",
        "10.0.0.5:1",
        "10.0.0.5:1",
    ]
    .map(|addr| addr.parse().unwrap());
    let kept: Vec<String> = useful_addresses(addrs.into_iter())
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        kept,
        [
            "10.0.0.5:1",
            "192.168.1.20:1",
            "203.0.113.9:1",
            "[2001:db8::1]:1",
            "[2001:db8::2]:1",
        ]
    );
}

async fn receiver(
    lifetime: Duration,
) -> (
    SyncTicket,
    mpsc::UnboundedReceiver<Option<String>>,
    tokio::task::JoinHandle<Result<Import, SyncError>>,
) {
    let (tx, events) = mpsc::unbounded_channel();
    let session = ReceiveSession::start(TransportMode::LoopbackOnly, "Bedroom TV", tx)
        .await
        .unwrap();
    let ticket = SyncTicket::decode(&session.ticket().encode()).unwrap();
    let served = tokio::spawn(session.serve(lifetime, SyncCancel::new()));
    (ticket, events, served)
}

async fn send_to(ticket: &SyncTicket) -> Result<Shared, SyncError> {
    send(
        TransportMode::LoopbackOnly,
        &SendTarget::Ticket(ticket.clone()),
        library(),
        SyncScope::ALL,
        "Phone",
        WAIT,
        SyncCancel::new(),
    )
    .await
}

#[tokio::test]
async fn scanning_the_new_devices_code_brings_it_the_library() {
    let (ticket, mut events, served) = receiver(WAIT).await;
    let sending = tokio::spawn(async move { send_to(&ticket).await });
    let import = timeout(WAIT, served).await.unwrap().unwrap().unwrap();
    assert_eq!(events.recv().await.unwrap().as_deref(), Some("Phone"));
    assert_eq!(import.device_name, "Phone");
    assert_eq!(import.state, library());
    assert!(!sending.is_finished(), "sent only once it is stored");
    import.finish(true).await;
    let shared = sending.await.unwrap().unwrap();
    assert_eq!(shared.device_name, "Bedroom TV");
    assert_eq!(shared.counts.playlists, 1);
}

#[tokio::test]
async fn a_wrong_secret_is_refused_and_the_code_still_works() {
    let (ticket, mut events, served) = receiver(WAIT).await;
    let mut wrong = ticket.clone();
    wrong.token = [7; 16];
    assert_eq!(
        send_to(&wrong).await,
        Err(SyncError::Refused(Refusal::Unauthorized))
    );
    assert!(events.try_recv().is_err(), "a stranger is never shown");
    let sending = tokio::spawn(async move { send_to(&ticket).await });
    let import = timeout(WAIT, served).await.unwrap().unwrap().unwrap();
    import.finish(true).await;
    assert!(sending.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_code_never_works_in_the_other_direction() {
    let (receive, _events, _served) = receiver(WAIT).await;
    let sharer = Sharer::start(WAIT).await;
    assert_eq!(
        send_to(&sharer.ticket).await,
        Err(SyncError::WrongDirection)
    );
    let imported = import_as("Phone", ImportSource::Ticket(receive), no_code).await;
    assert_eq!(imported.err(), Some(SyncError::WrongDirection));
}

#[tokio::test]
async fn an_unused_receive_code_runs_out() {
    let (_ticket, _events, served) = receiver(Duration::from_millis(1)).await;
    let served = timeout(WAIT, served).await.unwrap().unwrap();
    assert_eq!(served.err(), Some(SyncError::Timeout));
}

/// A receiver found nearby, and the number on its screen.
async fn waiting() -> (
    NearbyDevice,
    String,
    tokio::task::JoinHandle<Result<Import, SyncError>>,
) {
    let (tx, _) = mpsc::unbounded_channel();
    let session = ReceiveSession::start(TransportMode::LoopbackOnly, "Bedroom TV", tx)
        .await
        .unwrap();
    let (mut device, port) = session.announcement().unwrap();
    device.direct_addrs = vec![SocketAddr::from(([127, 0, 0, 1], port))];
    let number = session.number().to_owned();
    assert!(number.len() == 6 && number.bytes().all(|b| b.is_ascii_digit()));
    let served = tokio::spawn(session.serve(WAIT, SyncCancel::new()));
    (device, number, served)
}

async fn send_with_number(device: &NearbyDevice, number: &str) -> Result<Shared, SyncError> {
    let target = SendTarget::Nearby {
        device: device.clone(),
        number: number.to_owned(),
    };
    send(
        TransportMode::LoopbackOnly,
        &target,
        library(),
        SyncScope::ALL,
        "Study PC",
        WAIT,
        SyncCancel::new(),
    )
    .await
}

fn another(number: &str) -> String {
    format!("{:06}", (number.parse::<u32>().unwrap() + 1) % 1_000_000)
}

#[tokio::test]
async fn typing_the_waiting_devices_number_brings_it_the_library() {
    let (device, number, served) = waiting().await;
    let wrong = send_with_number(&device, &another(&number)).await;
    assert_eq!(wrong, Err(SyncError::WrongNumber));
    let sending = tokio::spawn(async move { send_with_number(&device, &number).await });
    let import = timeout(WAIT, served).await.unwrap().unwrap().unwrap();
    assert_eq!(import.device_name, "Study PC");
    assert_eq!(import.state, library());
    import.finish(true).await;
    assert_eq!(sending.await.unwrap().unwrap().device_name, "Bedroom TV");
}

#[tokio::test]
async fn a_number_tried_too_often_is_replaced() {
    let (device, number, served) = waiting().await;
    for _ in 0..MAX_NUMBER_TRIES {
        let wrong = send_with_number(&device, &another(&number)).await;
        assert_eq!(wrong, Err(SyncError::WrongNumber));
    }
    let served = timeout(WAIT, served).await.unwrap().unwrap();
    assert_eq!(served.err(), Some(SyncError::NumberSpent));
}

#[test]
fn a_device_between_the_two_fails_even_with_the_right_number() {
    let (sharer, receiver, between) = ([1; 32], [2; 32], [3; 32]);
    let (a, to_b) = Pairing::sharer("482913", &sharer, &between);
    let (b, to_a) = Pairing::receiver("482913", &between, &receiver);
    let (a, b) = (a.finish(&to_a).unwrap(), b.finish(&to_b).unwrap());
    assert!(a.sharer != b.sharer && a.receiver != b.receiver);
    let (a, to_b) = Pairing::sharer("482913", &sharer, &receiver);
    let (b, to_a) = Pairing::receiver("482913", &sharer, &receiver);
    let (a, b) = (a.finish(&to_a).unwrap(), b.finish(&to_b).unwrap());
    assert!(a.sharer == b.sharer && a.receiver == b.receiver);
    assert!(a.sharer != a.receiver, "one proof cannot be sent back");
}

#[tokio::test]
async fn setup_travels_only_with_the_selected_library_categories() {
    let (ticket, _events, served) = receiver(WAIT).await;
    let sending = tokio::spawn(async move {
        let transfer = Transfer {
            state: library(),
            setup: Some(DeviceSetup {
                profile: Some("synthetic".into()),
                guide: Some(crate::GuideChoices {
                    favorites: true,
                    recent: false,
                    all_channels: true,
                }),
            }),
        };
        let scope = SyncScope {
            watch_history: false,
            ..SyncScope::ALL
        };
        send(
            TransportMode::LoopbackOnly,
            &SendTarget::Ticket(ticket),
            transfer,
            scope,
            "Phone",
            WAIT,
            SyncCancel::new(),
        )
        .await
    });
    let import = timeout(WAIT, served).await.unwrap().unwrap().unwrap();
    assert_eq!(import.state.sources.len(), 1);
    assert!(import.state.watch_history.is_empty());
    let setup = import.setup.as_ref().unwrap();
    assert!(setup.profile.as_deref() == Some("synthetic"));
    assert!(!setup.guide.unwrap().recent);
    import.finish(false).await;
    assert!(sending.await.unwrap().is_err());
}
