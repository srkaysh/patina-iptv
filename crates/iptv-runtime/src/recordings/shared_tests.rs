use super::{
    tests::{owner, seed, until},
    *,
};
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MASTER: &[u8] = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1200000\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2400000\nhigh.m3u8\n";

struct Fixture {
    url: String,
    requests: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    generation: Arc<AtomicUsize>,
    fail_next: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fixture {
    async fn start() -> Self {
        Self::starting(false).await
    }
    async fn starting(hold: bool) -> Self {
        Self::serving(hold, false).await
    }
    async fn master() -> Self {
        Self::serving(false, true).await
    }
    async fn serving(hold: bool, master: bool) -> Self {
        let held = Arc::new(AtomicBool::new(hold));
        let paused = held.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = if master {
            "generated.m3u8"
        } else {
            "generated.ts"
        };
        let url = format!("http://{}/{path}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let generation = Arc::new(AtomicUsize::new(0));
        let fail_next = Arc::new(AtomicBool::new(false));
        let seen = requests.clone();
        let count = active.clone();
        let high = peak.clone();
        let current = generation.clone();
        let reject_next = fail_next.clone();
        let task = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
                    connection = listener.accept() => {
                        let (mut socket, _) = connection.unwrap();
                        let seen = seen.clone(); let count = count.clone(); let high = high.clone(); let current = current.clone(); let paused = paused.clone(); let reject_next = reject_next.clone();
                        tasks.spawn(async move {
                            let mut request = Vec::new();
                            while !request.ends_with(b"\r\n\r\n") { request.push(socket.read_u8().await?); }
                            seen.fetch_add(1, Ordering::SeqCst);
                            high.fetch_max(count.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                            struct Active(Arc<AtomicUsize>);
                            impl Drop for Active { fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); } }
                            let _active = Active(count);
                            let incarnation = current.load(Ordering::SeqCst);
                            if reject_next.load(Ordering::SeqCst) {
                                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: 6\r\nConnection: close\r\n\r\n\0\0\0\0\0\0").await?;
                                return Ok::<(), std::io::Error>(());
                            }
                            if master && !request.starts_with(b"GET /replacement.ts ") {
                                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\n\r\n", MASTER.len()).as_bytes()).await?;
                                socket.write_all(MASTER).await?;
                                let _ = socket.read_u8().await;
                                return Ok::<(), std::io::Error>(());
                            }
                            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n").await?;
                            let (mut reader, mut writer) = socket.into_split();
                            let mut packet = [0u8; 188 * 8];
                            for part in packet.as_chunks_mut::<188>().0 { part[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]); }
                            let mut interval = tokio::time::interval(Duration::from_millis(10));
                            loop {
                                tokio::select! {
                                    byte = reader.read_u8() => { let _ = byte; break; },
                                    _ = interval.tick() => {
                                        if current.load(Ordering::SeqCst) != incarnation { break; }
                                        if !paused.load(Ordering::SeqCst) { writer.write_all(&packet).await?; }
                                    }
                                }
                            }
                            Ok::<(), std::io::Error>(())
                        });
                    }
                }
            }
        });
        Self {
            url,
            requests,
            active,
            peak,
            generation,
            fail_next,
            held,
            task,
        }
    }
}
async fn source(owner: &Runtime, request: &Request) -> PlaySource {
    let id = SourceId(request.source);
    let channel = ContentId::from_stored(request.channel.clone());
    let (config, channel) = owner
        .services()
        .read(move |store| {
            Ok((
                store.source(id)?.unwrap().source.config,
                store.channel(id, &channel)?.unwrap().channel,
            ))
        })
        .await
        .unwrap();
    let context = crate::playback::stored_context(&config).unwrap();
    let iptv_guide::playback::Resolution::Play(source) = iptv_guide::playback::resolve(
        Some(&context),
        &channel,
        None,
        crate::playback::clock(now(), None),
    ) else {
        panic!("generated direct source")
    };
    source
}
// Test callers resolve from this real store snapshot, like an imported context.
impl Runtime {
    fn prepare_current_live_source(
        &self,
        surface: usize,
        id: SourceId,
        key: String,
        source: PlaySource,
    ) -> impl std::future::Future<Output = Result<PlaySource, crate::Error>> + use<> {
        let member = ContentId::from_stored(key.clone());
        let services = self.services();
        // Resolve fixture metadata on a worker before constructing the owned
        // preparation future; Runtime itself intentionally cannot cross threads.
        let authority = std::thread::spawn(move || {
            services.blocking(move |store| {
                let stored = store.source(id)?.unwrap();
                let channel = store.channel(id, &member)?.unwrap().channel;
                Ok(crate::playback::source_authority(&stored).resolve(&channel))
            })
        })
        .join()
        .unwrap()
        .unwrap();
        self.prepare_live_source(surface, id, key, source, authority)
    }
}
async fn open(owner: &Runtime, request: &Request) -> PlaySource {
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(owner.reserve_live_viewing(0, SourceId(request.source), &request.channel));
    owner
        .prepare_current_live_source(
            0,
            SourceId(request.source),
            request.channel.clone(),
            source(owner, request).await,
        )
        .await
        .unwrap()
}
async fn player(source: &PlaySource) -> tokio::net::TcpStream {
    let (address, path) = source
        .url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket
        .write_all(format!("GET /{path} HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(socket.read_u8().await.unwrap());
    }
    assert!(header.starts_with(b"HTTP/1.1 200"));
    let mut packet = [0; 188];
    socket.read_exact(&mut packet).await.unwrap();
    assert_eq!(packet[0], 0x47);
    socket
}
async fn manifest(source: &PlaySource) -> String {
    let (address, path) = source
        .url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket
        .write_all(
            format!("GET /{path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).await.unwrap();
    String::from_utf8(response).unwrap()
}
async fn wait(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
async fn record_now(owner: &Runtime, mut request: Request) -> JobId {
    request.start = now();
    request.end = request.start + 30;
    let id = owner.schedule_recording(request).await.unwrap();
    until(owner, id, |job| {
        job.status == Status::Recording && job.bytes >= 188
    })
    .await;
    id
}

#[tokio::test]
async fn live_capture_uses_one_incoming_and_keeps_it_after_playback_stops() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    assert_ne!(local.url, fixture.url);
    assert!(local.headers.is_empty());
    let playback = player(&local).await;
    let id = record_now(&owner, request).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.active.load(Ordering::SeqCst), 1);
    drop(playback);
    owner.release_viewing(0);
    let before = owner
        .recording_jobs()
        .await
        .unwrap()
        .into_iter()
        .find(|job| job.id == id)
        .unwrap()
        .bytes;
    until(&owner, id, |job| job.bytes > before).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    assert_eq!(
        until(&owner, id, |job| !job.status.active()).await.status,
        Status::Completed
    );
    wait(|| !owner.recordings.shared().lock().active.contains_key(&id)).await;
    owner.recordings.shared().retire_unused().await;
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    assert!(owner.recordings.shared().lock().inputs.is_empty());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn stopping_capture_preserves_local_playback_source_and_input() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let mut playback = player(&local).await;
    let incoming = owner.recordings.shared().lock().viewers[&0]
        .input
        .as_ref()
        .unwrap()
        .id;
    let id = record_now(&owner, request).await;
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    owner.recordings.shared().retire_unused().await;
    assert_eq!(
        owner.recordings.shared().lock().viewers[&0]
            .input
            .as_ref()
            .unwrap()
            .id,
        incoming
    );
    let mut packet = [0; 188];
    playback.read_exact(&mut packet).await.unwrap();
    assert_eq!(packet[0], 0x47);
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn immediate_replacement_joins_the_previous_incoming_before_opening() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let first = open(&owner, &request).await;
    let playback = player(&first).await;
    // Change only the resolved authentication context, as a portal token refresh
    // can do. The old owner is solely viewing, so it must retire first.
    let mut replacement = source(&owner, &request).await;
    replacement.set_header("X-Generated-Auth", "generated-new-context");
    assert!(owner.reserve_live_viewing(0, SourceId(request.source), &request.channel));
    let second = owner
        .prepare_current_live_source(0, SourceId(request.source), request.channel, replacement)
        .await
        .unwrap();
    assert_ne!(first.url, second.url);
    let next = player(&second).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture.peak.load(Ordering::SeqCst),
        1,
        "replacement cannot overlap its retiring provider owner"
    );
    drop(playback);
    drop(next);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn changed_auth_context_cannot_spend_a_shared_capture_discount() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    let id = record_now(&owner, request.clone()).await;
    let mut changed = source(&owner, &request).await;
    changed.set_header("X-Generated-Auth", "generated-changed");
    assert!(owner.reserve_live_viewing(0, SourceId(request.source), &request.channel));
    assert!(
        owner
            .prepare_current_live_source(0, SourceId(request.source), request.channel, changed)
            .await
            .is_err()
    );
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn shared_transport_failure_retains_partial_media_and_frees_playback_retry() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let first = open(&owner, &request).await;
    let playback = player(&first).await;
    let id = record_now(&owner, request.clone()).await;
    // End the first response and make the live input's reopen fail terminally so
    // the shared input ends and the recording finalizes as Partial.
    fixture.fail_next.store(true, Ordering::SeqCst);
    fixture.generation.fetch_add(1, Ordering::SeqCst);
    let job = until(&owner, id, |job| !job.status.active()).await;
    assert_eq!(job.status, Status::Partial);
    wait(|| !owner.recordings.shared().lock().active.contains_key(&id)).await;
    assert!(job.bytes >= 188);
    assert_eq!(job.bytes % 188, 0);
    fixture.fail_next.store(false, Ordering::SeqCst);
    let second = open(&owner, &request).await;
    assert_ne!(first.url, second.url);
    let next = player(&second).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 3);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    drop(playback);
    drop(next);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn shared_progressive_ts_rollover_keeps_playback_and_recording_alive() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let first = open(&owner, &request).await;
    let playback = player(&first).await;
    let id = record_now(&owner, request.clone()).await;
    let before = until(&owner, id, |job| job.bytes >= 188).await.bytes;
    // Server ends the progressive HTTP response; the shared live input reopens
    // in place so both playback and the active recording continue smoothly.
    fixture.generation.fetch_add(1, Ordering::SeqCst);
    let after = until(&owner, id, |job| {
        fixture.requests.load(Ordering::SeqCst) >= 2 && job.bytes > before
    })
    .await;
    assert_eq!(after.status, Status::Recording);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    let stopped = until(&owner, id, |job| !job.status.active()).await;
    assert_eq!(stopped.status, Status::Completed);
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

async fn xtream_account(owner: &Runtime, request: &Request, fixture: &Fixture, username: &str) {
    let source = SourceId(request.source);
    let base = fixture.url.trim_end_matches("/generated.ts").to_owned();
    let username = username.to_owned();
    owner
        .services()
        .call(move |store| {
            let mut stored = store.source(source)?.unwrap().source;
            stored.config = SourceConfig::Xtream(iptv_providers::model::XtreamCredentials {
                server_url: base,
                username: iptv_providers::Secret::new(username),
                password: iptv_providers::Secret::new("generated-secret"),
                user_agent: None,
            });
            store.update_source(source, &stored)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn pending_account_owner_stays_budgeted_when_its_surface_switches_accounts() {
    let a = Fixture::starting(true).await;
    let b = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let old = seed(&owner, &a.url).await;
    xtream_account(&owner, &old, &a, "generated-a").await;
    let sibling = seed(&owner, &a.url).await;
    xtream_account(&owner, &sibling, &a, "generated-a").await;
    let other = seed(&owner, &b.url).await;
    xtream_account(&owner, &other, &b, "generated-b").await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(owner.reserve_live_viewing(0, SourceId(old.source), &old.channel));
    let pending = tokio::spawn(owner.prepare_current_live_source(
        0,
        SourceId(old.source),
        old.channel.clone(),
        source(&owner, &old).await,
    ));
    wait(|| a.requests.load(Ordering::SeqCst) == 1).await;
    assert!(owner.reserve_live_viewing(0, SourceId(other.source), &other.channel));
    let switched = tokio::spawn(owner.prepare_current_live_source(
        0,
        SourceId(other.source),
        other.channel.clone(),
        source(&owner, &other).await,
    ));
    assert!(owner.reserve_live_viewing(1, SourceId(sibling.source), &sibling.channel));
    let returning = tokio::spawn(owner.prepare_current_live_source(
        1,
        SourceId(sibling.source),
        sibling.channel.clone(),
        source(&owner, &sibling).await,
    ));
    wait(|| a.requests.load(Ordering::SeqCst) == 2).await;
    a.held.store(false, Ordering::SeqCst);
    assert!(pending.await.unwrap().is_err());
    assert!(switched.await.unwrap().is_ok());
    assert!(returning.await.unwrap().is_ok());
    assert_eq!(
        a.peak.load(Ordering::SeqCst),
        1,
        "the original account's pending request must retire before another surface opens it"
    );
    assert_eq!(b.peak.load(Ordering::SeqCst), 1);
    owner.release_viewing(0);
    owner.release_viewing(1);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn reused_incarnation_cannot_attach_the_old_incoming_at_the_same_url() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    let id = record_now(&owner, request.clone()).await;
    let source_id = SourceId(request.source);
    owner
        .services()
        .call(move |store| {
            let mut source = store.source(source_id)?.unwrap().source;
            source.config = SourceConfig::M3u(iptv_providers::model::M3uSourceConfig {
                location: iptv_providers::SecretUrl::new(
                    "https://example.test/generated-replacement.m3u",
                ),
                user_agent: None,
                referrer: None,
                origin: None,
            });
            store.update_source(source_id, &source)
        })
        .await
        .unwrap();
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(!owner.reserve_live_viewing(1, source_id, &request.channel));
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

fn background_owner(directory: &Path) -> Runtime {
    let mut ports = crate::Ports::new(directory.to_owned(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let runtime = Runtime::new(ports);
    runtime.start_services();
    super::tests::one_stream(&runtime);
    runtime
}

#[tokio::test]
async fn suspended_shared_viewer_retains_capture_budget_and_resumes_the_same_input() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = background_owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    let id = record_now(&owner, request.clone()).await;
    drop(playback);
    host::suspend_viewing(dir.path());
    assert!(owner.recordings.shared().lock().viewers.is_empty());
    assert!(
        !owner
            .recordings
            .shared()
            .lock()
            .capacity(request.source, None)
    );
    assert!(host::resume_viewing(dir.path()));
    assert!(owner.recordings.shared().lock().viewers[&0].input.is_some());
    let resumed = player(&local).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(resumed);
    owner.release_viewing(0);
    assert!(owner.shutdown_recording_host());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn background_shared_input_outlives_the_ui_executor_and_finishes_once() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let owner = background_owner(&root);
    let mut request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    request.start = now();
    request.end = request.start + 10;
    let id = owner.schedule_recording(request).await.unwrap();
    until(&owner, id, |job| {
        job.status == Status::Recording && job.bytes >= 188
    })
    .await;
    let state = owner.recordings.shared().clone();
    drop(playback);
    assert!(owner.drain_services());
    drop(owner);
    let services = state.host.lock().unwrap().as_ref().unwrap().accept();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let job = loop {
        let job = services
            .read(move |store| store.recording_job(id))
            .await
            .unwrap()
            .unwrap();
        if !job.status.active() {
            break job;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(job.status, Status::Completed);
    assert!(job.bytes >= 188);
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert!(state.stop());
    assert!(state.lock().inputs.is_empty());
}

#[tokio::test]
async fn adaptive_master_retires_probe_then_preserves_native_handoff_and_capture_budget() {
    let fixture = Fixture::master().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let mut request = seed(&owner, &fixture.url).await;
    let fallback = open(&owner, &request).await;
    assert_ne!(fallback.url, fixture.url);
    assert!(fallback.headers.is_empty());
    assert_eq!(owner.recordings.shared().lock().inputs.len(), 1);
    assert!(
        owner
            .recordings
            .shared()
            .lock()
            .shared_for(request.source, &request.channel)
            .is_none()
    );
    // Immediately open native adaptive playback through its owned capability.
    // Its manifest still offers both variants; the probe selected neither.
    let manifest = manifest(&fallback).await;
    assert!(manifest.contains("BANDWIDTH=1200000"));
    assert!(manifest.contains("BANDWIDTH=2400000"));
    assert!(manifest.contains("low.m3u8"));
    assert!(manifest.contains("high.m3u8"));
    assert_eq!(
        fixture.requests.load(Ordering::SeqCst),
        2,
        "the probe must not select or fetch a variant"
    );
    assert_eq!(
        fixture.peak.load(Ordering::SeqCst),
        1,
        "native handoff must not overlap its unsupported probe"
    );
    request.start = now();
    request.end = request.start + 30;
    assert!(
        owner.schedule_recording(request).await.is_err(),
        "independent capture still needs a spare permitted connection"
    );
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 2);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn actual_app_source_without_a_user_agent_shares_with_recording_defaults() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(owner.reserve_live_viewing(0, SourceId(request.source), &request.channel));
    let original = PlaySource::new(&fixture.url);
    assert!(original.header("User-Agent").is_none());
    let local = owner
        .prepare_current_live_source(
            0,
            SourceId(request.source),
            request.channel.clone(),
            original,
        )
        .await
        .unwrap();
    let playback = player(&local).await;
    let id = record_now(&owner, request).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn per_channel_user_agent_precedes_playlist_and_network_defaults_when_sharing() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let source_id = SourceId(request.source);
    let channel_id = ContentId::from_stored(request.channel.clone());
    owner
        .services()
        .call(move |store| {
            let mut stored = store.source(source_id)?.unwrap().source;
            if let SourceConfig::M3u(config) = &mut stored.config {
                config.user_agent = Some("GeneratedPlaylist/1".into());
            }
            store.update_source(source_id, &stored)?;
            let mut channel = store.channel(source_id, &channel_id)?.unwrap().channel;
            if let iptv_providers::model::StreamLocator::Url { headers, .. } = &mut channel.stream {
                headers.push(("user-agent".into(), "GeneratedChannel/1".into()));
            }
            store.replace_catalog(source_id, &[], &[channel], &[], &[])
        })
        .await
        .unwrap();
    assert_eq!(
        source(&owner, &request).await.header("User-Agent"),
        Some("GeneratedChannel/1")
    );
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    assert_eq!(
        owner.recordings.shared().lock().viewers[&0]
            .input
            .as_ref()
            .unwrap()
            .source
            .header("User-Agent"),
        Some("GeneratedChannel/1")
    );
    let id = record_now(&owner, request).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn a_new_incarnation_uses_fresh_provider_limit_after_a_stale_view_reservation() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    super::tests::automatic_streams(&owner);
    let request = seed(&owner, &fixture.url).await;
    let first = open(&owner, &request).await;
    let playback = player(&first).await;
    let source_id = SourceId(request.source);
    owner
        .services()
        .call(move |store| {
            let mut source = store.source(source_id)?.unwrap().source;
            if let SourceConfig::M3u(config) = &mut source.config {
                config.location =
                    iptv_providers::SecretUrl::new("https://example.test/generated-new.m3u");
            }
            store.update_source(source_id, &source)
        })
        .await
        .unwrap();
    assert!(owner.reserve_live_viewing(0, source_id, &request.channel));
    // Model a provisional reservation made before the source-incarnation poll
    // discarded the old provider's observed hard allowance.
    owner
        .recordings
        .shared()
        .lock()
        .viewers
        .get_mut(&0)
        .unwrap()
        .limit = 1;
    let prepared = owner
        .prepare_current_live_source(
            0,
            source_id,
            request.channel.clone(),
            source(&owner, &request).await,
        )
        .await
        .unwrap();
    assert_ne!(first.url, prepared.url);
    owner
        .recordings
        .shared()
        .lock()
        .provider_limits
        .insert(source_id.0, 3);
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(
        owner.recordings.shared().lock().capacity(source_id.0, None),
        "the newly registered owner must not retain the old incarnation's hard allowance"
    );
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn owned_native_fallback_and_on_demand_retire_before_next_live_probe() {
    for context in [None, Some("vod:generated"), Some("catch-up:generated")] {
        let fixture = Fixture::master().await;
        let dir = tempfile::tempdir().unwrap();
        let owner = owner(dir.path());
        let request = seed(&owner, &fixture.url).await;
        refresh_accounts(&owner.services(), owner.recordings.shared())
            .await
            .unwrap();
        let fallback = if let Some(context) = context {
            assert!(owner.reserve_viewing(0, SourceId(request.source)));
            owner
                .prepare_independent_source(
                    0,
                    Some((SourceId(request.source), context.into())),
                    source(&owner, &request).await,
                    None,
                )
                .await
                .unwrap()
        } else {
            open(&owner, &request).await
        };
        assert!(manifest(&fallback).await.contains("BANDWIDTH=2400000"));
        wait(|| fixture.active.load(Ordering::SeqCst) == 1).await;
        let replacement = fixture.url.replace("generated.m3u8", "replacement.ts");
        let next = seed(&owner, &replacement).await;
        let local = open(&owner, &next).await;
        let playback = player(&local).await;
        assert_eq!(
            fixture.peak.load(Ordering::SeqCst),
            1,
            "the old adaptive/VOD/catch-up HTTP owner must close before probing live"
        );
        assert_eq!(
            fixture.requests.load(Ordering::SeqCst),
            if context.is_none() { 3 } else { 2 }
        );
        drop(playback);
        owner.release_viewing(0);
        assert!(owner.drain_services());
    }
}

#[tokio::test]
async fn rejected_live_and_independent_zaps_preserve_current_pending_preparation() {
    let capture = Fixture::start().await;
    let pending = Fixture::starting(true).await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let recording = seed(&owner, &capture.url).await;
    xtream_account(&owner, &recording, &capture, "generated-capture").await;
    let viewing = seed(&owner, &pending.url).await;
    xtream_account(&owner, &viewing, &pending, "generated-viewing").await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    let id = record_now(&owner, recording.clone()).await;
    assert!(owner.reserve_live_viewing(0, SourceId(viewing.source), &viewing.channel));
    let prepared = tokio::spawn(owner.prepare_current_live_source(
        0,
        SourceId(viewing.source),
        viewing.channel.clone(),
        source(&owner, &viewing).await,
    ));
    wait(|| pending.requests.load(Ordering::SeqCst) == 1).await;
    let revision = owner.recordings.shared().lock().viewer_revision[&0];
    assert!(!owner.reserve_viewing(0, SourceId(recording.source)));
    assert!(!owner.reserve_live_viewing(0, SourceId(recording.source), &recording.channel));
    assert_eq!(
        owner.recordings.shared().lock().viewer_revision[&0],
        revision
    );
    pending.held.store(false, Ordering::SeqCst);
    let local = prepared.await.unwrap().unwrap();
    let playback = player(&local).await;
    assert_eq!(pending.requests.load(Ordering::SeqCst), 1);
    assert_eq!(pending.peak.load(Ordering::SeqCst), 1);
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

/// `reserve_viewing_for` is a reserve, with the lease effects the two-phase
/// admission documents: a pending preparation of the surface ends in an error
/// without the provider answering (never a source), and the reservation takes
/// a new revision, so an earlier `Held` can no longer commit. Dropping the
/// explicit `cancel_preparation` call alone survives this test: the revision
/// change ends the preparation about a second later (see the B1 report).
#[tokio::test]
async fn reserving_a_viewing_ends_the_surfaces_pending_preparation_and_bumps_its_revision() {
    use crate::parental::{Refused, Reserved, ViewingKind, ViewingRequest};

    let pending = Fixture::starting(true).await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let viewing = seed(&owner, &pending.url).await;
    xtream_account(&owner, &viewing, &pending, "generated-viewing").await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    let id = SourceId(viewing.source);
    let request = ViewingRequest {
        surface: 0,
        source: Some((id, &viewing.channel)),
        kind: ViewingKind::Live,
        target: None,
    };
    let Reserved::Held(first) = owner.reserve_viewing_for(&request, None) else {
        panic!("the first reserve fits")
    };
    let prepared = tokio::spawn(owner.prepare_current_live_source(
        0,
        id,
        viewing.channel.clone(),
        source(&owner, &viewing).await,
    ));
    wait(|| pending.requests.load(Ordering::SeqCst) == 1).await;

    let Reserved::Held(second) = owner.reserve_viewing_for(&request, None) else {
        panic!("the second reserve replaces the first")
    };
    assert!(second.revision > first.revision);
    // The provider is still holding the response: the replaced reservation
    // must end the preparation, not the provider.
    let ended = tokio::time::timeout(Duration::from_secs(5), prepared)
        .await
        .expect("the reserve ended the preparation of the viewing it replaced");
    assert!(ended.unwrap().is_err());
    pending.held.store(false, Ordering::SeqCst);
    assert_eq!(
        owner.commit_viewing(first, &request, None, None),
        Err(Refused::Superseded)
    );
    assert!(owner.commit_viewing(second, &request, None, None).is_ok());
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn live_preparation_revalidates_enabled_membership_and_channel_authority_after_media_wait() {
    for mutation in ["disabled", "removed", "blocked", "stream"] {
        let fixture = Fixture::starting(true).await;
        let dir = tempfile::tempdir().unwrap();
        let owner = owner(dir.path());
        let request = seed(&owner, &fixture.url).await;
        refresh_accounts(&owner.services(), owner.recordings.shared())
            .await
            .unwrap();
        let source_id = SourceId(request.source);
        let channel_id = ContentId::from_stored(request.channel.clone());
        let original_incarnation = owner
            .services()
            .read(move |store| store.source_incarnation(source_id))
            .await
            .unwrap();
        assert!(owner.reserve_live_viewing(0, source_id, &request.channel));
        let preparation = tokio::spawn(owner.prepare_current_live_source(
            0,
            source_id,
            request.channel.clone(),
            source(&owner, &request).await,
        ));
        wait(|| fixture.requests.load(Ordering::SeqCst) == 1).await;
        owner
            .services()
            .call(move |store| {
                match mutation {
                    "disabled" => {
                        let mut policy = store.source_policy(source_id)?;
                        policy.enabled = false;
                        store.set_source_policy(source_id, policy)?;
                    }
                    "removed" => {
                        store.replace_catalog(source_id, &[], &[], &[], &[])?;
                    }
                    "blocked" => store.set_blocked(source_id, &channel_id, true)?,
                    "stream" => {
                        let mut channel = store.channel(source_id, &channel_id)?.unwrap().channel;
                        if let iptv_providers::model::StreamLocator::Url { headers, .. } =
                            &mut channel.stream
                        {
                            headers.push((
                                "Authorization".into(),
                                "Generated changed identity".into(),
                            ));
                        }
                        store.replace_catalog(source_id, &[], &[channel], &[], &[])?;
                    }
                    _ => unreachable!(),
                }
                assert_eq!(store.source_incarnation(source_id)?, original_incarnation);
                Ok(())
            })
            .await
            .unwrap();
        fixture.held.store(false, Ordering::SeqCst);
        assert!(
            preparation.await.unwrap().is_err(),
            "late {mutation} invalidates the original preparation"
        );
        assert!(owner.recordings.shared().lock().inputs.is_empty());
        wait(|| fixture.active.load(Ordering::SeqCst) == 0).await;
        assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
        owner.release_viewing(0);
        assert!(owner.drain_services());
    }
}

#[tokio::test]
async fn unchanged_protected_live_member_reaches_the_app_grant_boundary() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let source_id = SourceId(request.source);
    let channel = ContentId::from_stored(request.channel.clone());
    owner
        .services()
        .call(move |store| store.set_blocked(source_id, &channel, true))
        .await
        .unwrap();
    // The runtime preserves authority; the app's final synchronous parental
    // grant check decides whether the native source may be published.
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    drop(playback);
    owner.release_viewing(0);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn rejected_reused_viewer_releases_only_its_own_capture_input_reference() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &fixture.url).await;
    let local = open(&owner, &request).await;
    let playback = player(&local).await;
    let id = record_now(&owner, request.clone()).await;
    drop(playback);
    owner.release_viewing(0);
    let source_id = SourceId(request.source);
    assert!(owner.reserve_live_viewing(1, source_id, &request.channel));
    let resolved = source(&owner, &request).await;
    owner
        .services()
        .call(move |store| {
            let mut policy = store.source_policy(source_id)?;
            policy.enabled = false;
            store.set_source_policy(source_id, policy)
        })
        .await
        .unwrap();
    assert!(
        owner
            .prepare_current_live_source(1, source_id, request.channel, resolved)
            .await
            .is_err()
    );
    assert!(owner.recordings.shared().lock().viewers[&1].input.is_none());
    assert_eq!(
        fixture.active.load(Ordering::SeqCst),
        1,
        "capture retains its own owner"
    );
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    // Durable completion and the remote socket closing can precede the
    // capture task's lease release and the registry's acknowledged shutdown.
    // Observe the actual owner release, then join retirement before inspecting
    // accounting; a closing entry deliberately remains counted until that join.
    wait(|| !owner.recordings.shared().lock().active.contains_key(&id)).await;
    tokio::time::timeout(Duration::from_secs(5), owner.retire_viewing_inputs(1))
        .await
        .expect("capture input retirement acknowledged");
    wait(|| fixture.active.load(Ordering::SeqCst) == 0).await;
    assert!(owner.recordings.shared().lock().inputs.is_empty());
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    owner.release_viewing(1);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn recording_link_resolution_revalidates_member_authority_before_shared_attachment() {
    use iptv_providers::{
        Secret,
        model::{MacAddress, StalkerCredentials, StreamLocator},
        stalker::{PortalMode, StalkerPortal, StalkerSession},
    };
    for mutation in ["disabled", "removed", "blocked", "stream"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let portal_url = format!("http://{}/c/", listener.local_addr().unwrap());
        let (entered, seen) = tokio::sync::oneshot::channel();
        let (release, resumed) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            assert!(
                String::from_utf8(request)
                    .unwrap()
                    .contains("action=create_link")
            );
            entered.send(()).unwrap();
            resumed.await.unwrap();
            let body = r#"{"js":{"cmd":"ffmpeg http://127.0.0.1:9/generated.ts"}}"#;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let owner = owner(dir.path());
        let request = seed(&owner, "http://127.0.0.1:9/generated.ts").await;
        let source_id = SourceId(request.source);
        let channel_id = ContentId::from_stored(request.channel.clone());
        let expected_member = channel_id.clone();
        let credentials = StalkerCredentials {
            portal_url,
            mac: MacAddress::parse("00:1A:79:00:00:81").unwrap(),
            serial: None,
            device_id: None,
            device_id2: None,
            signature: None,
            signature2: None,
            login: None,
            password: None,
        };
        let config = SourceConfig::Stalker(credentials.clone());
        let stored_config = config.clone();
        let job = owner
            .services()
            .call(move |store| {
                let mut source = store.source(source_id)?.unwrap().source;
                source.config = stored_config;
                store.update_source(source_id, &source)?;
                let mut channel = store.channel(source_id, &channel_id)?.unwrap().channel;
                channel.stream = StreamLocator::Stalker {
                    cmd: "ffmpeg /generated-live".into(),
                    link: Default::default(),
                };
                store.replace_catalog(source_id, &[], &[channel], &[], &[])?;
                store.schedule_recording(JobId(81), &request, now())?;
                Ok(store.recording_job(JobId(81))?.unwrap())
            })
            .await
            .unwrap();
        let portal = StalkerPortal::from_credentials(
            &credentials,
            &iptv_providers::stalker::endpoint_candidates(&credentials.portal_url).unwrap()[0],
            PortalMode::Simple,
        )
        .unwrap();
        let session = StalkerSession::resume(portal, Secret::new("generated-session-token"), None);
        owner.recordings.shared().contexts.lock().unwrap().insert(
            source_id.0,
            ContextEntry {
                pointer: 0,
                config,
                value: iptv_guide::playback::PlaybackContext::stalker(session),
            },
        );
        let services = owner.services();
        let work = services.clone();
        let state = owner.recordings.shared().clone();
        let resolving =
            services.spawn(async move { resolve(&work, &state, &job, &CancelToken::new()).await });
        tokio::time::timeout(Duration::from_secs(5), seen)
            .await
            .unwrap()
            .unwrap();
        owner
            .services()
            .call(move |store| {
                match mutation {
                    "disabled" => {
                        let mut policy = store.source_policy(source_id)?;
                        policy.enabled = false;
                        store.set_source_policy(source_id, policy)?;
                    }
                    "removed" => {
                        store.replace_catalog(source_id, &[], &[], &[], &[])?;
                    }
                    "blocked" => store.set_blocked(source_id, &expected_member, true)?,
                    "stream" => {
                        let mut channel =
                            store.channel(source_id, &expected_member)?.unwrap().channel;
                        channel.stream = StreamLocator::Stalker {
                            cmd: "ffmpeg /changed-live".into(),
                            link: Default::default(),
                        };
                        store.replace_catalog(source_id, &[], &[channel], &[], &[])?;
                    }
                    _ => unreachable!(),
                }
                Ok(())
            })
            .await
            .unwrap();
        release.send(()).unwrap();
        assert_eq!(
            resolving.await.unwrap().is_err(),
            mutation != "blocked",
            "accepted intent survives a viewing block; late {mutation} still validates operational authority"
        );
        server.await.unwrap();
        assert!(owner.drain_services());
    }
}

#[tokio::test]
async fn viewing_searches_past_an_owner_with_different_resolved_headers() {
    matching_owner_at_capacity(false).await;
}

#[tokio::test]
async fn capture_reselects_the_matching_owner_after_resolution_at_capacity() {
    matching_owner_at_capacity(true).await;
}

async fn matching_owner_at_capacity(capture: bool) {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(2))
        .unwrap();
    std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
    let owner = owner(dir.path());
    crate::settings::load(&owner);
    let request = seed(&owner, &fixture.url).await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    let mut sockets = Vec::new();
    for surface in 0..2 {
        let mut stream = source(&owner, &request).await;
        stream.set_header("X-Generated-Auth", &format!("generated-{surface}"));
        assert!(owner.reserve_live_viewing(surface, SourceId(request.source), &request.channel));
        let local = owner
            .prepare_current_live_source(
                surface,
                SourceId(request.source),
                request.channel.clone(),
                stream,
            )
            .await
            .unwrap();
        sockets.push(player(&local).await);
    }
    // Hash iteration order is irrelevant: choose the other actual ready owner
    // after observing which owner the provisional identity-only search picks.
    let wanted = {
        let data = owner.recordings.shared().lock();
        let first = data.shared_for(request.source, &request.channel).unwrap();
        data.viewers
            .values()
            .filter_map(|lease| lease.input.as_ref())
            .find(|incoming| incoming.id != first.id)
            .unwrap()
            .clone()
    };
    if capture {
        let id = SourceId(request.source);
        let key = ContentId::from_stored(request.channel.clone());
        let headers = wanted.source.headers.clone();
        owner
            .services()
            .call(move |store| {
                let mut channel = store.channel(id, &key)?.unwrap().channel;
                if let iptv_providers::model::StreamLocator::Url {
                    headers: current, ..
                } = &mut channel.stream
                {
                    *current = headers;
                } else {
                    panic!("generated URL channel");
                }
                store.replace_catalog(id, &[], &[channel], &[], &[])
            })
            .await
            .unwrap();
        let job = record_now(&owner, request.clone()).await;
        assert_eq!(
            owner.recordings.shared().lock().active[&job]
                .0
                .input
                .as_ref()
                .unwrap()
                .id,
            wanted.id
        );
        owner.stop_recording(job).await.unwrap();
        until(&owner, job, |job| !job.status.active()).await;
    } else {
        assert!(owner.reserve_live_viewing(2, SourceId(request.source), &request.channel));
        let local = owner
            .prepare_current_live_source(
                2,
                SourceId(request.source),
                request.channel.clone(),
                wanted.source.clone(),
            )
            .await
            .unwrap();
        assert_eq!(local.url, wanted.input.shared().unwrap().url());
        owner.release_viewing(2);
    }
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 2);
    drop(sockets);
    owner.release_viewing(0);
    owner.release_viewing(1);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn resolved_authority_cannot_be_rebound_to_an_edited_account_or_channel() {
    for timing in ["queued", "before-entry"] {
        for mutation in ["account", "channel-headers"] {
            let fixture = Fixture::start().await;
            let dir = tempfile::tempdir().unwrap();
            let owner = owner(dir.path());
            let request = seed(&owner, &fixture.url).await;
            xtream_account(&owner, &request, &fixture, "generated-account-a").await;
            refresh_accounts(&owner.services(), owner.recordings.shared())
                .await
                .unwrap();
            let id = SourceId(request.source);
            let member = ContentId::from_stored(request.channel.clone());
            let expected_member = member.clone();
            let authority = owner
                .services()
                .read(move |store| {
                    let stored = store.source(id)?.unwrap();
                    let row = store.channel(id, &member)?.unwrap();
                    Ok(crate::playback::source_authority(&stored).resolve(&row.channel))
                })
                .await
                .unwrap();
            let stream = source(&owner, &request).await;
            assert!(owner.reserve_live_viewing(0, id, &request.channel));
            let gate = {
                let mut slots = owner.recordings.shared().preparations.lock().unwrap();
                slots
                    .entry(0)
                    .or_insert_with(|| (CancelToken::new(), Arc::default()))
                    .1
                    .clone()
            };
            let held = gate.lock().await;
            let prepare = || {
                owner.prepare_live_source(
                    0,
                    id,
                    request.channel.clone(),
                    stream.clone(),
                    authority.clone(),
                )
            };
            let queued = if timing == "queued" {
                let (arrived, arrival) = tokio::sync::oneshot::channel();
                owner
                    .recordings
                    .shared()
                    .preparation_arrivals
                    .lock()
                    .unwrap()
                    .insert(0, arrived);
                let queued = tokio::spawn(prepare());
                // A spawn alone says nothing about the worker's progress. The
                // actual task must reach the still-held surface gate before
                // the edit, so this differs from the before-entry case.
                tokio::time::timeout(Duration::from_secs(5), arrival)
                    .await
                    .expect("preparation did not reach the held surface gate")
                    .expect("preparation exited before reaching the held surface gate");
                Some(queued)
            } else {
                None
            };
            if mutation == "account" {
                xtream_account(&owner, &request, &fixture, "generated-account-b").await;
            } else {
                owner
                    .services()
                    .call(move |store| {
                        let mut channel = store.channel(id, &expected_member)?.unwrap().channel;
                        if let iptv_providers::model::StreamLocator::Url { headers, .. } =
                            &mut channel.stream
                        {
                            headers
                                .push(("X-Generated-Auth".into(), "generated-new-channel".into()));
                        }
                        store.replace_catalog(id, &[], &[channel], &[], &[])
                    })
                    .await
                    .unwrap();
            }
            let previous_incarnation = authority.incarnation().to_owned();
            let current_incarnation = owner
                .services()
                .read(move |store| store.source_incarnation(id))
                .await
                .unwrap();
            assert_eq!(
                current_incarnation != previous_incarnation,
                mutation == "account"
            );
            // Even an updated account cache cannot relabel the caller's older
            // credentials/channel snapshot while it waits at this surface.
            refresh_accounts(&owner.services(), owner.recordings.shared())
                .await
                .unwrap();
            let prepared = queued.unwrap_or_else(|| tokio::spawn(prepare()));
            drop(held);
            assert!(prepared.await.unwrap().is_err(), "{timing}/{mutation}");
            assert_eq!(fixture.requests.load(Ordering::SeqCst), 0);
            assert!(owner.recordings.shared().lock().inputs.is_empty());
            owner.release_viewing(0);
            // A fresh resolution using the new, supported public store state
            // remains usable; rejection does not poison the numeric source ID.
            let current = open(&owner, &request).await;
            let socket = player(&current).await;
            assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
            drop(socket);
            owner.release_viewing(0);
            assert!(owner.drain_services());
        }
    }
}

/// A live HLS stream whose first segment starts as TS but loses sync after
/// the player already opened its first packets. Each resolve hands out a
/// new tokenized URL, as Stalker links and expiring M3U URLs do. The player
/// retries as soon as its playback ends: the second failure sends the
/// stream to the provider's own transport, recorded before the player saw
/// the end, whatever its URL's token.
#[tokio::test]
async fn a_first_segment_failing_after_its_first_packets_falls_back_on_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/generated.m3u8", listener.local_addr().unwrap());
    let segments = Arc::new(AtomicUsize::new(0));
    let requested = segments.clone();
    // The player holds its first packet before the segment's lost sync is
    // sent. A delay would not order them: an ingest scheduled late reads the
    // whole segment at once and refuses it before offering any packet.
    let joined = Arc::new(tokio::sync::Notify::new());
    let player_joined = joined.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let requested = requested.clone();
            let joined = player_joined.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await?);
                }
                // This fixture handles one request per socket. The manifest
                // must tell the relay to open a new connection for the segment.
                let head = |length| {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                    )
                };
                if request.starts_with(b"GET /generated.m3u8") {
                    let body = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
                                 #EXTINF:1,\nsegment.ts\n";
                    socket.write_all(head(body.len()).as_bytes()).await?;
                    return socket.write_all(body).await;
                }
                requested.fetch_add(1, Ordering::SeqCst);
                let mut packets = [[0x47u8; 188]; 4];
                packets[0][..4].copy_from_slice(&[0x47, 0x40, 0, 0x10]);
                packets[3][0] = 0;
                let body = packets.concat();
                socket.write_all(head(body.len()).as_bytes()).await?;
                socket.write_all(&body[..2 * 188]).await?;
                socket.flush().await?;
                // The rest, with its lost sync, once the player has joined.
                joined.notified().await;
                socket.write_all(&body[2 * 188..]).await
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    let request = seed(&owner, &url).await;
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    let mut attempt = 0;
    let mut resolve = || {
        attempt += 1;
        let request = request.clone();
        let (owner, url) = (&owner, url.clone());
        async move {
            let mut source = source(owner, &request).await;
            source.url = format!("{url}?token=generated-{attempt}");
            assert!(owner.reserve_live_viewing(0, SourceId(request.source), &request.channel));
            owner
                .prepare_current_live_source(
                    0,
                    SourceId(request.source),
                    request.channel.clone(),
                    source,
                )
                .await
                .unwrap()
        }
    };
    for round in 1..=2 {
        let shared = resolve().await;
        assert!(
            !shared.url.contains("token"),
            "attempt {round} must use the shared input's own address"
        );
        let mut playback = player(&shared).await;
        assert_eq!(
            segments.load(Ordering::SeqCst),
            round,
            "attempt {round} must open a fresh shared segment"
        );
        joined.notify_one();
        let mut rest = Vec::new();
        let _ = playback.read_to_end(&mut rest).await;
    }
    let fallback = resolve().await;
    assert!(
        manifest(&fallback).await.contains("segment.ts"),
        "the third attempt plays the provider's own transport"
    );
    assert_eq!(segments.load(Ordering::SeqCst), 2, "no third shared ingest");
    owner.release_viewing(0);
    assert!(owner.drain_services());
    server.abort();
}

#[tokio::test]
async fn recovery_release_replaces_stalled_sole_viewer_input_within_limit_one() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/generated.ts", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let req_s = requests.clone();
    let active_s = active.clone();
    let peak_s = peak.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let attempt = req_s.fetch_add(1, Ordering::SeqCst) + 1;
            let active_c = active_s.clone();
            let peak_c = peak_s.clone();
            tokio::spawn(async move {
                struct Active(Arc<AtomicUsize>);
                impl Drop for Active {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await?);
                }
                let current = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                peak_c.fetch_max(current, Ordering::SeqCst);
                let _guard = Active(active_c);
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let (mut reader, mut writer) = socket.into_split();
                let mut pkt = [attempt as u8; 188];
                pkt[0] = 0x47;
                if attempt == 1 {
                    // Send initial packets so the input becomes ready, then trickle slowly.
                    writer.write_all(&pkt.repeat(8)).await?;
                    let mut slow = tokio::time::interval(Duration::from_millis(250));
                    loop {
                        tokio::select! {
                            _ = reader.read_u8() => break,
                            _ = slow.tick() => {
                                if writer.write_all(&pkt).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    let burst = pkt.repeat(8);
                    let mut fast = tokio::time::interval(Duration::from_millis(10));
                    loop {
                        tokio::select! {
                            _ = reader.read_u8() => break,
                            _ = fast.tick() => {
                                if writer.write_all(&burst).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                Ok::<(), std::io::Error>(())
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
    let owner = owner(dir.path());
    crate::settings::load(&owner);
    let request = seed(&owner, &url).await;
    let first = open(&owner, &request).await;
    let _p1 = player(&first).await;
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // Recovery unconditionally marks the surface's own input for replacement
    // while keeping its lease intact for replacement admission accounting.
    let started = std::time::Instant::now();
    owner.begin_viewing_recovery(0);
    let second = open(&owner, &request).await;
    assert_ne!(
        first.url, second.url,
        "sole viewer recovery must replace the stalled LiveInput"
    );
    let mut p2 = player(&second).await;
    let mut buf = [0u8; 188 * 4];
    p2.read_exact(&mut buf).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "sole viewer recovery took {:?}",
        started.elapsed()
    );
    assert_eq!(
        peak.load(Ordering::SeqCst),
        1,
        "limit 1: second connection must open only after first closes"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    drop(p2);
    owner.release_viewing(0);
    assert!(owner.drain_services());
    server.abort();
}

#[tokio::test]
async fn shared_recording_survives_trickle_stall_and_reconnects_in_place_within_limit_one() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/generated.ts", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let req_s = requests.clone();
    let active_s = active.clone();
    let peak_s = peak.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let attempt = req_s.fetch_add(1, Ordering::SeqCst) + 1;
            let active_c = active_s.clone();
            let peak_c = peak_s.clone();
            tokio::spawn(async move {
                struct Active(Arc<AtomicUsize>);
                impl Drop for Active {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await?);
                }
                let current = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                peak_c.fetch_max(current, Ordering::SeqCst);
                let _guard = Active(active_c);
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let (mut reader, mut writer) = socket.into_split();
                let mut pkt = [attempt as u8; 188];
                pkt[0] = 0x47;
                let full_chunk = pkt.repeat(16); // ~300 KiB/s at 10 ms
                if attempt == 1 {
                    let start = tokio::time::Instant::now();
                    let mut fast = tokio::time::interval(Duration::from_millis(10));
                    while start.elapsed() < Duration::from_secs(5) {
                        tokio::select! {
                            _ = reader.read_u8() => return Ok::<(), std::io::Error>(()),
                            _ = fast.tick() => {
                                if writer.write_all(&full_chunk).await.is_err() {
                                    return Ok(());
                                }
                            }
                        }
                    }
                    // Drop to ~5% of baseline rate while keeping the socket open.
                    let mut slow = tokio::time::interval(Duration::from_millis(25));
                    loop {
                        tokio::select! {
                            _ = reader.read_u8() => break,
                            _ = slow.tick() => {
                                if writer.write_all(&pkt).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    let mut fast = tokio::time::interval(Duration::from_millis(10));
                    loop {
                        tokio::select! {
                            _ = reader.read_u8() => break,
                            _ = fast.tick() => {
                                if writer.write_all(&full_chunk).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                Ok::<(), std::io::Error>(())
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
    let owner = owner(dir.path());
    crate::settings::load(&owner);
    let request = seed(&owner, &url).await;
    let first = open(&owner, &request).await;
    let _p1 = player(&first).await;
    let id = record_now(&owner, request.clone()).await;
    let _ = until(&owner, id, |job| job.bytes >= 188).await;

    // Even if the viewer retries while the recording holds the shared input,
    // it re-attaches without exceeding limit 1, and the ingestor's rate test
    // reconnects upstream in place so the recording keeps its file intact.
    owner.begin_viewing_recovery(0);
    let reopened = open(&owner, &request).await;
    assert_eq!(
        reopened.url, first.url,
        "viewer re-attaches to the recording's shared input"
    );
    let _p2 = player(&reopened).await;

    tokio::time::timeout(Duration::from_secs(24), async {
        while requests.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("ingestor must reconnect in place after trickle");
    let at_reconnect = until(&owner, id, |_| true).await.bytes;
    let after = tokio::time::timeout(
        Duration::from_secs(10),
        until(&owner, id, |job| job.bytes > at_reconnect + 4096),
    )
    .await
    .expect("post-reconnect bytes must reach the recording file");
    assert_eq!(after.status, Status::Recording);
    assert_eq!(
        peak.load(Ordering::SeqCst),
        1,
        "connection count must never exceed 1"
    );
    owner.stop_recording(id).await.unwrap();
    let stopped = until(&owner, id, |job| !job.status.active()).await;
    assert_eq!(stopped.status, Status::Completed);
    assert!(stopped.bytes > at_reconnect);
    owner.release_viewing(0);
    assert!(owner.drain_services());
    server.abort();
}

#[tokio::test]
async fn multiview_tile_sharing_keeps_input_alive_while_surface_zero_recovers() {
    let fixture = Fixture::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
    let owner = owner(dir.path());
    crate::settings::load(&owner);
    let request = seed(&owner, &fixture.url).await;

    let first = open(&owner, &request).await;
    let _p0 = player(&first).await;
    // Surface 1 (multiview tile) shares the same live input under limit 1.
    assert!(owner.reserve_live_viewing(1, SourceId(request.source), &request.channel));
    let tile_src = source(&owner, &request).await;
    let tile = owner
        .prepare_current_live_source(
            1,
            SourceId(request.source),
            request.channel.clone(),
            tile_src,
        )
        .await
        .unwrap();
    assert_eq!(tile.url, first.url);
    let _p1 = player(&tile).await;

    // Surface 0 recovers: marking recovery must not tear down surface 1's shared input.
    owner.begin_viewing_recovery(0);
    let reopened = open(&owner, &request).await;
    assert_eq!(reopened.url, first.url);
    assert_eq!(fixture.peak.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);

    owner.release_viewing(0);
    owner.release_viewing(1);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn seeded_runtime_shared_recording_and_recovery_soak() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let soak_seed: u64 = 0x5041_5449_4e41_0101;
    eprintln!("runtime live fault soak: seed={soak_seed:#018x} limit=1");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/soak.ts", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (eof_attempt_2_tx, eof_attempt_2_rx) = tokio::sync::watch::channel(false);
    let req_s = requests.clone();
    let active_s = active.clone();
    let peak_s = peak.clone();
    let server = tokio::spawn(async move {
        let mut seq: u32 = 1;
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.set_nodelay(true);
            let attempt = req_s.fetch_add(1, Ordering::SeqCst) + 1;
            let active_c = active_s.clone();
            let peak_c = peak_s.clone();
            let mut eof_rx = eof_attempt_2_rx.clone();
            let start_seq = seq;
            seq = seq.wrapping_add(10_000);
            tokio::spawn(async move {
                struct Active(Arc<AtomicUsize>);
                impl Drop for Active {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await?);
                }
                let current = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                peak_c.fetch_max(current, Ordering::SeqCst);
                let _guard = Active(active_c);
                // Inject a brief 503 on attempt 3 to exercise retry under limit 1.
                if attempt == 3 {
                    socket
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await?;
                    return Ok::<(), std::io::Error>(());
                }
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let (mut reader, mut writer) = socket.into_split();
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                let mut local_seq = start_seq;
                for _ in 0..2000 {
                    tokio::select! {
                        _ = reader.read_u8() => break,
                        _ = async { let _ = eof_rx.wait_for(|&done| done).await; }, if attempt == 2 => break,
                        _ = tick.tick() => {
                            let mut pkt = [0u8; 188];
                            pkt[0] = 0x47;
                            pkt[1] = 0x01;
                            pkt[2] = 0x00;
                            pkt[3] = 0x10;
                            pkt[4..8].copy_from_slice(&local_seq.to_be_bytes());
                            local_seq = local_seq.wrapping_add(1);
                            if writer.write_all(&pkt.repeat(4)).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok::<(), std::io::Error>(())
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
    let owner = owner(dir.path());
    crate::settings::load(&owner);
    let request = seed(&owner, &url).await;

    // 1. Sole viewer recovery replaces the input cleanly within limit 1.
    let first = open(&owner, &request).await;
    let p1 = player(&first).await;
    drop(p1);
    owner.begin_viewing_recovery(0);
    let replaced = open(&owner, &request).await;
    assert_ne!(
        replaced.url, first.url,
        "sole viewer recovery must replace the input"
    );
    let _p2 = player(&replaced).await;

    // 2. Shared recording survives provider EOF (attempt 2) + 503 (attempt 3) +
    //    viewer recovery without exceeding limit 1.
    let id = record_now(&owner, request.clone()).await;
    let _ = until(&owner, id, |job| job.bytes >= 188 * 4).await;
    owner.begin_viewing_recovery(0);
    let reattached = open(&owner, &request).await;
    assert_eq!(
        reattached.url, replaced.url,
        "viewer must re-attach to the recording's shared input"
    );
    let _p3 = player(&reattached).await;
    // Trigger provider EOF on attempt 2 only after recording bytes and viewer
    // reattachment are both confirmed.
    eof_attempt_2_tx.send_replace(true);

    tokio::time::timeout(Duration::from_secs(12), async {
        while requests.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("ingestor must recover past EOF + 503 onto attempt 4");

    let after_bytes = until(&owner, id, |_| true).await.bytes;
    let grew = tokio::time::timeout(
        Duration::from_secs(6),
        until(&owner, id, |job| job.bytes > after_bytes + 188 * 8),
    )
    .await
    .expect("recording must continue receiving post-recovery bytes");
    assert_eq!(grew.status, Status::Recording);
    assert_eq!(
        peak.load(Ordering::SeqCst),
        1,
        "Invariant 1: runtime soak peak connections must stay 1"
    );

    owner.stop_recording(id).await.unwrap();
    let stopped = until(&owner, id, |job| !job.status.active()).await;
    assert_eq!(stopped.status, Status::Completed);
    let rec_file = owner.recording_file(id).await.unwrap();
    let data = std::fs::read(&rec_file).unwrap();
    assert!(
        !data.is_empty() && data.len() % 188 == 0,
        "Invariant 5: recording file must contain whole 188-byte TS packets"
    );
    assert!(
        data.as_chunks::<188>().0.iter().all(|pkt| pkt[0] == 0x47),
        "Invariant 5: every recorded TS packet must start with 0x47 sync byte"
    );
    owner.release_viewing(0);
    assert!(owner.drain_services());
    server.abort();
}

#[tokio::test]
async fn live_admission_waits_for_an_unretained_input_then_reserves_only_one_slot() {
    use crate::model::LiveViewingCapacity::{Available, Closing, Full};
    use crate::parental::ViewingAdmission;

    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let source = SourceId(1);
    let state = owner.recordings.shared();
    let old_id = 1;
    {
        let mut data = state.lock();
        data.limits.insert(source.0, 1);
        let mut lease = data.lease(source.0);
        lease.pending = Some(old_id);
        data.inputs.insert(
            old_id,
            super::shared::Registered {
                lease: lease.clone(),
                closing: false,
            },
        );
        data.viewers.insert(1, lease);
    }

    let capacity = || owner.live_viewing_capacity(Some(2), source, "generated-next");
    assert_eq!(capacity(), Full);
    let admit = |surface| {
        owner.reserve_and_commit_viewing(
            surface,
            Some((source, "generated-next")),
            true,
            None,
            None,
            None,
        )
    };
    assert!(matches!(admit(2), ViewingAdmission::CapacityFull));
    // release_viewing removes the lease synchronously, before retire_unused can mark it.
    state.lock().viewers.remove(&1);
    assert_eq!(capacity(), Closing);
    state.lock().inputs.get_mut(&old_id).unwrap().closing = true;
    assert_eq!(capacity(), Closing);

    let wait_one = owner.wait_for_live_viewing_capacity(Some(2), source, "generated-next".into());
    let wait_two = owner.wait_for_live_viewing_capacity(Some(3), source, "generated-next".into());
    tokio::pin!(wait_one, wait_two);
    assert!(
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(wait_one.as_mut().poll(cx).is_pending())
        })
        .await
    );
    assert!(
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(wait_two.as_mut().poll(cx).is_pending())
        })
        .await
    );

    state.lock().inputs.remove(&old_id);
    state.inputs_changed.notify_waiters();
    tokio::join!(wait_one, wait_two);
    assert_eq!(capacity(), Available);
    assert!(matches!(admit(2), ViewingAdmission::Admitted));
    assert!(matches!(admit(3), ViewingAdmission::CapacityFull));
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn live_passthrough_uses_live_relay_while_independent_source_stays_non_live() {
    let dir = tempfile::tempdir().unwrap();
    let owner = owner(dir.path());
    // A `.mpd` URL bypasses shared LiveInput and goes straight to Transport::passthrough.
    let url = "http://127.0.0.1:1/generated/live.mpd";
    let request = seed(&owner, url).await;

    // Confirmed live source (`prepare_live_source` -> `share = true`) uses a live relay.
    let _prepared = open(&owner, &request).await;
    let live_relay = {
        let data = owner.recordings.shared().lock();
        let lease = data.viewers.get(&0).expect("live viewer lease");
        match &lease.input.as_ref().expect("live input").input {
            super::shared::Transport::Passthrough(passthrough) => passthrough.is_live(),
            super::shared::Transport::Shared(_) => {
                panic!("DASH live URL must use passthrough transport")
            }
        }
    };
    assert!(
        live_relay,
        "live passthrough must use start_live_with_policy"
    );
    owner.release_viewing(0);
    owner.retire_viewing_inputs(0).await;

    // Non-live independent source (`prepare_independent_source` -> `share = false`) stays non-live.
    assert!(owner.reserve_viewing(0, SourceId(request.source)));
    let _prepared = owner
        .prepare_independent_source(
            0,
            Some((SourceId(request.source), "generated-vod".into())),
            source(&owner, &request).await,
            None,
        )
        .await
        .unwrap();
    let independent_relay = {
        let data = owner.recordings.shared().lock();
        let lease = data.viewers.get(&0).expect("independent viewer lease");
        match &lease.input.as_ref().expect("independent input").input {
            super::shared::Transport::Passthrough(passthrough) => passthrough.is_live(),
            super::shared::Transport::Shared(_) => {
                panic!("independent source must use passthrough transport")
            }
        }
    };
    assert!(
        !independent_relay,
        "independent/VOD passthrough must stay on non-live start_with_policy"
    );
    owner.release_viewing(0);
    assert!(owner.drain_services());
}
