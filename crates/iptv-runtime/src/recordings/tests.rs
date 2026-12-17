use super::*;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source},
};
use std::{
    cell::Cell,
    io::{Read, Write},
    rc::Rc,
};

#[test]
fn an_idle_unknown_playlist_does_not_lower_a_known_accounts_allowance() {
    let mut data = Data::default();
    data.accounts.insert(
        1,
        Account::Xtream("https://example.test".into(), "generated".into()),
    );
    data.provider_limits.insert(1, 2);
    data.limits.insert(1, 2);
    data.accounts.insert(2, Account::Unknown);
    data.limits.insert(2, 1);
    data.viewers.insert(0, data.lease(1));
    assert!(
        data.capacity(1, None),
        "an idle M3U playlist is not a one-stream cap on Xtream"
    );
    data.viewers.insert(1, data.lease(1));
    assert!(
        !data.capacity(1, None),
        "the known two-stream allowance still applies"
    );
    data.viewers.remove(&1);
    data.viewers.insert(1, data.lease(2));
    assert!(
        !data.capacity(1, Some(0)),
        "an active unknown-account stream still shares the conservative budget"
    );
}

#[test]
fn registered_unknown_inputs_keep_their_limit_without_a_viewer() {
    for closing in [false, true] {
        let mut data = Data::default();
        data.accounts.insert(
            1,
            Account::Xtream("https://example.test".into(), "generated".into()),
        );
        data.provider_limits.insert(1, 2);
        data.limits.insert(1, 2);
        data.accounts.insert(2, Account::Unknown);
        data.limits.insert(2, 1);
        let mut lease = data.lease(2);
        lease.pending = Some(7);
        data.inputs.insert(7, shared::Registered { lease, closing });
        assert!(
            !data.capacity(1, None),
            "a pending or closing input still owns its upstream slot"
        );
        data.inputs.clear();
        assert!(
            data.capacity(1, None),
            "capacity returns after acknowledged retirement"
        );
    }
}

#[test]
fn an_idle_known_account_does_not_lower_an_unknown_playlists_configured_limit() {
    let mut data = Data::default();
    data.accounts.insert(
        1,
        Account::Xtream("https://example.test".into(), "generated".into()),
    );
    data.provider_limits.insert(1, 1);
    data.limits.insert(1, 1);
    data.accounts.insert(2, Account::Unknown);
    data.limits.insert(2, 2);
    data.viewers.insert(0, data.lease(2));
    assert!(
        data.capacity(2, None),
        "an idle known account does not prove an alias for M3U"
    );
    data.viewers.insert(1, data.lease(1));
    assert!(
        !data.capacity(2, Some(0)),
        "an occupied known account still shares the conservative budget"
    );
}

#[test]
fn a_claim_is_in_the_way_only_when_the_viewer_fits_without_it() {
    let mut data = Data::default();
    data.accounts.insert(1, Account::Unknown);
    data.limits.insert(1, 2);
    data.viewers.insert(0, data.lease(1));
    data.cast_viewers.insert(1, data.lease(1));
    // A recording and the connection only it holds.
    let mut recording = data.lease(1);
    recording.pending = Some(7);
    data.inputs.insert(
        7,
        shared::Registered {
            lease: recording.clone(),
            closing: false,
        },
    );
    data.active
        .insert(JobId(1), (recording, CancelToken::new()));
    let tile =
        |data: &Data, claims| data.capacity_count(&data.lease(1), Some(1), None, false, claims);
    assert!(!tile(&data, true));
    assert!(tile(&data, false), "ending the claims makes room");
    data.limits.insert(1, 1);
    assert!(
        !tile(&data, false),
        "the main stream alone fills one stream"
    );
}

#[test]
fn a_reported_connection_allowance_is_not_masked_by_the_default() {
    let mut settings = iptv_settings::Settings::new();
    // Automatic: the provider's allowance, else two streams (#482).
    assert_eq!(connection_limit(&settings, Some(3)), 3);
    assert_eq!(connection_limit(&settings, None), 2);
    assert_eq!(connection_limit(&settings, Some(0)), 2);
    assert_eq!(connection_limit(&settings, Some(1)), 1);
    // A number in Settings applies to every playlist.
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    assert_eq!(connection_limit(&settings, Some(3)), 1);
    assert_eq!(connection_limit(&settings, None), 1);
    // A manual value cannot override the provider's lower hard limit.
    let mut data = Data::default();
    data.accounts.insert(1, Account::Unknown);
    data.provider_limits.insert(1, 1);
    data.limits.insert(1, 3);
    data.viewers.insert(0, data.lease(1));
    assert!(!data.capacity(1, None));
}

#[test]
fn a_queued_registration_cannot_outlive_its_application_owner() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().to_owned(), |_| {
        panic!("a wake report must not open the catalog")
    });
    ports.recording_schedule = |_| {
        CALLS.fetch_add(1, Ordering::SeqCst);
    };
    let owner = Runtime::new(ports);
    owner.start_services();
    owner.recordings.shared().lock().ready = true;
    let state = owner.recordings.shared().clone();
    let publication = state.publication.lock().unwrap();
    let queued = state.clone();
    let services = owner.services();
    let worker = std::thread::spawn(move || queued.publish_schedule(&services, 0, true));
    assert!(owner.drain_services());
    drop(publication);
    assert!(!worker.join().unwrap());
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);
}

#[test]
fn a_registration_spanning_native_restart_cannot_publish_the_old_report() {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    type Gate = (SyncSender<()>, Receiver<()>);
    static GATE: std::sync::Mutex<Option<Gate>> = std::sync::Mutex::new(None);
    fn register(_: bool) {
        let (entered, release) = GATE.lock().unwrap().take().unwrap();
        entered.send(()).unwrap();
        release.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().to_owned(), |_| {
        panic!("a wake report must not open the catalog")
    });
    ports.recording_schedule = register;
    let owner = Runtime::new(ports);
    owner.start_services();
    owner.recordings.shared().lock().ready = true;
    let (entered, seen) = sync_channel(1);
    let (release, parked) = sync_channel(1);
    *GATE.lock().unwrap() = Some((entered, parked));
    let state = owner.recordings.shared().clone();
    let services = owner.services();
    let worker = std::thread::spawn(move || state.publish_schedule(&services, 0, true));
    seen.recv_timeout(Duration::from_secs(10)).unwrap();
    // The execution gate changes this identity before a successor can load.
    owner.recordings.shared().execution().generation += 1;
    release.send(()).unwrap();
    assert!(!worker.join().unwrap());
    assert_eq!(owner.recordings.shared().lock().published_schedule, None);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn the_host_is_told_whether_a_capture_is_due_and_a_late_poll_cannot_replace_it() {
    static PUBLISHED: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());
    fn publish(active: bool) {
        PUBLISHED.lock().unwrap().push(active);
    }
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().to_owned(), |_| {
        panic!("a publication must not open the catalog")
    });
    ports.recording_schedule = publish;
    let owner = Runtime::new(ports);
    owner.start_services();
    let at = now();
    // A job an earlier version left for later is not a capture to run for.
    let mut job = Job {
        id: JobId(1),
        source_current: true,
        series_start: None,
        request: Request {
            source: 1,
            channel: "generated".into(),
            channel_name: "Generated channel".into(),
            title: "Generated program".into(),
            start: at + 86400,
            end: at + 86460,
        },
        status: Status::Scheduled,
        bytes: 0,
        message: String::new(),
    };
    {
        let mut data = owner.recordings.shared().lock();
        data.ready = true;
        data.jobs = vec![job.clone()];
    }
    assert!(
        owner
            .recordings
            .shared()
            .publish_schedule(&owner.services(), 0, false)
    );
    assert_eq!(*PUBLISHED.lock().unwrap(), [false]);
    // An unchanged poll does not call the host again.
    assert!(
        owner
            .recordings
            .shared()
            .publish_schedule(&owner.services(), 0, false)
    );
    assert_eq!(PUBLISHED.lock().unwrap().len(), 1);
    job.request.start = at - 1;
    job.request.end = at + 60;
    {
        let mut data = owner.recordings.shared().lock();
        data.intent_revision += 1;
        data.jobs = vec![job];
    }
    owner.publish_recording_schedule().await.unwrap();
    assert_eq!(PUBLISHED.lock().unwrap().last(), Some(&true));
    assert!(
        !owner
            .recordings
            .shared()
            .publish_schedule(&owner.services(), 0, false)
    );
    assert_eq!(
        PUBLISHED.lock().unwrap().len(),
        2,
        "a late native poll cannot replace the newer capture"
    );
    assert!(owner.drain_services());
}

#[test]
fn media_finalization_moves_once_and_never_replaces_an_existing_recording() {
    let directory = tempfile::tempdir().unwrap();
    let from = directory.path().join("generated.part");
    let to = directory.path().join("generated.ts");
    std::fs::write(&from, b"generated new media").unwrap();
    std::fs::write(&to, b"generated retained media").unwrap();
    assert!(finalize_name(&from, &to).is_err());
    assert_eq!(std::fs::read(&to).unwrap(), b"generated retained media");
    assert!(from.exists());
    std::fs::remove_file(&to).unwrap();
    finalize_name(&from, &to).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read(&to).unwrap(), b"generated new media");
}

pub(super) fn owner(directory: &Path) -> Runtime {
    let owner = Runtime::new(crate::Ports::new(directory.to_owned(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    }));
    owner.start_services();
    one_stream(&owner);
    owner
}

/// These scenarios count connections against one stream at once, the
/// default before #482 (Automatic gives an unreported provider two). A
/// scenario that wrote its own settings keeps them.
pub(super) fn one_stream(owner: &Runtime) {
    streams_at_once(owner, 1, false);
}

/// Streams at once left Automatic, so a provider's reported allowance
/// applies (#482).
pub(super) fn automatic_streams(owner: &Runtime) {
    streams_at_once(owner, 0, true);
}

fn streams_at_once(owner: &Runtime, value: i64, replace: bool) {
    let path = owner.services().directory().join("settings.json");
    if replace || !path.exists() {
        let mut settings = iptv_settings::Settings::new();
        settings
            .set(
                "playlists.max_connections",
                iptv_settings::Value::Int(value),
            )
            .unwrap();
        std::fs::create_dir_all(owner.services().directory()).unwrap();
        std::fs::write(&path, settings.to_json_string()).unwrap();
    }
    crate::settings::load(owner);
}
pub(super) async fn seed(owner: &Runtime, url: &str) -> Request {
    let url = url.to_owned();
    owner
        .services()
        .call(move |store| {
            let source = store.add_source(&Source {
                name: "Synthetic recording source".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })?;
            let parsed = iptv_providers::m3u::parse_m3u(&format!(
                "#EXTM3U\n#EXTINF:-1 tvg-id=\"generated\",Generated channel\n{url}\n"
            ));
            let channels = parsed.channels.items;
            store.replace_catalog(source, &parsed.groups, &channels, &[], &[])?;
            Ok(Request {
                source: source.0,
                channel: channels[0].id.as_str().into(),
                channel_name: "Generated channel".into(),
                title: "Generated program".into(),
                start: now() + 3600,
                end: now() + 7200,
            })
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn record_now_uses_the_reported_spare_connection_and_preserves_viewing() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    automatic_streams(&owner);
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    owner
        .recordings
        .shared()
        .lock()
        .provider_limits
        .insert(request.source, 3);
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(owner.reserve_viewing(0, SourceId(request.source)));
    request.start = now();
    request.end = request.start + 20;
    let id = owner.schedule_recording(request).await.unwrap();
    until(&owner, id, |job| {
        job.status == Status::Recording && job.bytes > 0
    })
    .await;
    assert_eq!(owner.recordings.shared().lock().viewers.len(), 1);
    owner.stop_recording(id).await.unwrap();
    let job = until(&owner, id, |job| job.status == Status::Completed).await;
    assert!(job.bytes >= 188);
    assert_eq!(owner.recordings.shared().lock().viewers.len(), 1);
    assert!(owner.drain_services());
}

#[tokio::test]
async fn record_now_says_a_full_library_before_it_starts() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let owner = owner(&root);
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    // Three reservations leave exactly enough library space for a fourth
    // capture. One retained packet puts it over budget on every filesystem.
    streams_at_once(&owner, 4, true);
    let state = owner.recordings.shared();
    let reservations = [JobId(-1), JobId(-2), JobId(-3)];
    {
        let mut data = state.lock();
        let lease = data.lease(request.source);
        for id in reservations {
            data.active.insert(id, (lease.clone(), CancelToken::new()));
        }
    }
    let media = media_directory(&root);
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(media.join("1.ts"), [0x47; 188]).unwrap();
    request.start = now();
    request.end = request.start + 20;
    let error = owner.schedule_recording(request.clone()).await.unwrap_err();
    assert_eq!(
        error.recording_space_refusal(),
        Some(iptv_core::recording::SpaceRefusal::LibraryFull)
    );
    assert!(
        owner.recording_snapshot().is_empty(),
        "nothing was accepted"
    );
    // Keep the reservations. Removing just the packet lets the same request fit.
    std::fs::remove_file(media.join("1.ts")).unwrap();
    let id = owner.schedule_recording(request).await.unwrap();
    owner.stop_recording(id).await.unwrap();
    for id in reservations {
        assert!(state.lock().active.remove(&id).is_some());
    }
    assert!(owner.drain_services());
}

#[test]
fn space_admission_counts_a_library_not_created_yet_as_empty() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    std::fs::create_dir_all(&root).unwrap();
    assert!(space_admission(&root, &[], 60).is_ok());
    // A day at the estimated rate is capped at one recording's maximum,
    // which a real temporary directory may or may not hold: either answer
    // is the free-space check, never a storage failure.
    if let Err(error) = space_admission(&root, &[], iptv_core::recording::MAX_DURATION) {
        assert_eq!(
            error.recording_space_refusal(),
            Some(iptv_core::recording::SpaceRefusal::InsufficientFreeSpace)
        );
    }
}

#[cfg(windows)]
#[test]
fn recording_storage_queries_free_space_on_the_windows_data_volume() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("Generated recording library");
    std::fs::create_dir(&root).unwrap();
    assert!(available_space(&root).is_some());
    assert_eq!(available_space(&root.join("missing")), None);
    let truncated = directory.path().join("Generated recording library\0suffix");
    assert_eq!(available_space(&truncated), None);
}

#[tokio::test]
async fn a_capture_the_host_stops_early_keeps_its_partial_file_and_the_reason() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    request.start = now();
    request.end = request.start + 60;
    let id = owner.schedule_recording(request).await.unwrap();
    until(&owner, id, |job| {
        job.status == Status::Recording && job.bytes > 0
    })
    .await;
    assert_eq!(owner.stop_captures(host::EarlyStop::TvOff), 1);
    let job = until(&owner, id, |job| job.status == Status::Partial).await;
    assert!(job.bytes >= 188, "the partial file is kept");
    assert_eq!(job.message, host::EarlyStop::TvOff.reason());
    assert!(owner.recordings.shared().lock().stop_reasons.is_empty());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn viewer_stop_keeps_a_capture_terminal_when_the_background_host_shuts_down() {
    for stop_after_park_decision in [None, Some(false), Some(true)] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("profile");
        let mut ports = crate::Ports::new(root.clone(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([17; 32]))
        });
        ports.background_recordings = true;
        let owner = Runtime::new(ports);
        owner.start_services();
        let services = owner.services();
        let state = owner.recordings.shared();
        assert!(state.background());
        let mut request = seed(&owner, "https://example.test/generated.ts").await;
        request.start = now() - 10;
        request.end = now() + 120;
        let id = JobId(951);
        let job = services
            .call(move |store| {
                store.schedule_recording(id, &request, request.start)?;
                assert!(store.transition_recording(
                    id,
                    Status::Scheduled,
                    Status::Recording,
                    188,
                    "Recording",
                )?);
                Ok(store.recording_job(id)?.unwrap())
            })
            .await
            .unwrap();
        std::fs::create_dir_all(media_directory(&root)).unwrap();
        std::fs::write(path(&services, id, true), [0x47; 188]).unwrap();
        let stop = CancelToken::new();
        let lease = state.lock().lease(job.request.source);
        state.lock().active.insert(id, (lease, stop.clone()));
        if stop_after_park_decision == Some(false) {
            owner.stop_recording(id).await.unwrap();
            assert!(stop.is_canceled());
        }
        let shutdown = CancelToken::new();
        shutdown.cancel();

        // A Stop received before or during publication must retire the spool.
        // Shutdown alone still parks it for a later owner.
        if stop_after_park_decision == Some(true) {
            use std::{
                future::{Future, poll_fn},
                pin::pin,
                task::Poll,
            };
            let (arrived, parked) = tokio::sync::oneshot::channel();
            let (release, held) = tokio::sync::oneshot::channel();
            *state.shutdown_requeue.lock().unwrap() = Some((arrived, held));
            let mut capture = pin!(record(&services, state, &job, &stop, &shutdown));
            tokio::select! {
                () = capture.as_mut() => panic!("capture finished before the requeue checkpoint"),
                ready = parked => ready.unwrap(),
            }
            let mut stop_request = pin!(owner.stop_recording(id));
            poll_fn(|cx| {
                assert!(stop_request.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            release.send(()).unwrap();
            let ((), stopped) = tokio::join!(capture, stop_request);
            stopped.unwrap();
        } else {
            record(&services, state, &job, &stop, &shutdown).await;
        }
        recover(&services).await.unwrap();
        let saved = services
            .read(move |store| store.recording_job(id))
            .await
            .unwrap()
            .unwrap();
        if stop_after_park_decision.is_some() {
            assert_eq!(saved.status, Status::Partial, "{saved:?}");
            assert_eq!(
                std::fs::read(owner.recording_file(id).await.unwrap()).unwrap(),
                [0x47; 188]
            );
        } else {
            assert_eq!(saved.status, Status::Scheduled, "{saved:?}");
            assert!(path(&services, id, true).is_file());
        }
        assert_eq!(saved.bytes, 188);
        assert!(owner.drain_services());
    }
}

#[test]
fn repeated_host_stops_skip_captures_already_closing() {
    let state = State::default();
    let stopped_by_viewer = JobId(41);
    let stopped_by_host = JobId(42);
    {
        let mut data = state.lock();
        let viewer_stop = CancelToken::new();
        viewer_stop.cancel();
        let lease = data.lease(1);
        data.active
            .insert(stopped_by_viewer, (lease.clone(), viewer_stop));
        data.active
            .insert(stopped_by_host, (lease, CancelToken::new()));
    }
    assert_eq!(state.stop_captures(host::EarlyStop::TvOff), 1);
    assert_eq!(state.stop_captures(host::EarlyStop::TvOff), 0);
    assert_eq!(state.stop_captures(host::EarlyStop::BackgroundLimit), 0);
    let data = state.lock();
    assert!(data.active.values().all(|(_, stop)| stop.is_canceled()));
    assert!(!data.stop_reasons.contains_key(&stopped_by_viewer));
    assert_eq!(
        data.stop_reasons.get(&stopped_by_host),
        Some(&host::EarlyStop::TvOff.reason())
    );
}

#[tokio::test]
async fn tv_standby_rejects_new_and_recovered_captures_without_losing_the_spool() {
    static STANDBY_NOTICES: Mutex<Vec<crate::RecordingFailure>> = Mutex::new(Vec::new());
    for recovering in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("generated-app");
        let mut ports = crate::Ports::new(root.clone(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
        });
        ports.recording_standby = Some(|| true);
        ports.recording_failed = |reason| STANDBY_NOTICES.lock().unwrap().push(reason);
        let owner = Runtime::new(ports);
        owner.start_services();
        let mut request = seed(&owner, "https://example.test/generated.ts").await;
        request.start = now();
        request.end = request.start + 60;
        let id = if recovering {
            let id = JobId(909);
            std::fs::create_dir_all(media_directory(&root)).unwrap();
            std::fs::write(path(&owner.services(), id, true), [0x47; 188]).unwrap();
            owner
                .services()
                .call(move |store| {
                    store.schedule_recording(id, &request, request.start)?;
                    let recording = store.recording_job(id)?.expect("generated job");
                    assert!(store.claim_recording(&recording)?);
                    Ok(())
                })
                .await
                .unwrap();
            owner.start_recordings();
            id
        } else {
            owner.schedule_recording(request).await.unwrap()
        };

        let job = until(&owner, id, |job| !job.status.active()).await;
        assert_eq!(job.message, host::EarlyStop::TvOff.reason());
        if recovering {
            assert_eq!((job.status, job.bytes), (Status::Partial, 188));
            assert_eq!(
                std::fs::read(owner.recording_file(id).await.unwrap()).unwrap(),
                [0x47; 188]
            );
        } else {
            assert_eq!((job.status, job.bytes), (Status::Failed, 0));
        }
        assert!(!path(&owner.services(), id, true).exists());
        assert!(owner.drain_services());
        assert_eq!(
            std::mem::take(&mut *STANDBY_NOTICES.lock().unwrap()),
            [crate::RecordingFailure::TvStandby]
        );
    }
}

#[tokio::test]
async fn a_capture_that_fails_to_open_notifies_the_host_once() {
    static OPEN_FAILURE_NOTICES: Mutex<Vec<crate::RecordingFailure>> = Mutex::new(Vec::new());
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.recording_failed = |reason| OPEN_FAILURE_NOTICES.lock().unwrap().push(reason);
    let owner = Runtime::new(ports);
    owner.start_services();
    let mut request = seed(&owner, "https://example.test/generated.ts").await;
    // The accepted job cannot open a spool if a file blocks its media directory.
    std::fs::write(media_directory(&root), b"generated obstructing file").unwrap();
    request.start = now();
    request.end = request.start + 60;
    let id = JobId(910);
    owner
        .services()
        .call(move |store| store.schedule_recording(id, &request, request.start))
        .await
        .unwrap();
    owner.start_recordings();
    let job = until(&owner, id, |job| job.status == Status::Failed).await;
    assert!(job.message.contains("storage unavailable"));
    assert!(owner.drain_services());
    assert_eq!(
        *OPEN_FAILURE_NOTICES.lock().unwrap(),
        [crate::RecordingFailure::Unexpected]
    );
}

#[tokio::test]
async fn an_expired_active_capture_keeps_its_media_and_reports_recovery_once() {
    use std::sync::atomic::AtomicUsize;
    static EXPIRED_CAPTURE_NOTICES: AtomicUsize = AtomicUsize::new(0);
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.recording_failed = |reason| {
        assert_eq!(reason, crate::RecordingFailure::Unexpected);
        EXPIRED_CAPTURE_NOTICES.fetch_add(1, Ordering::Relaxed);
    };
    let owner = Runtime::new(ports);
    owner.start_services();
    let mut request = seed(&owner, "https://example.test/generated.ts").await;
    request.start = now() - 120;
    request.end = now() - 60;
    let id = JobId(911);
    std::fs::create_dir_all(media_directory(&root)).unwrap();
    std::fs::write(path(&owner.services(), id, true), [0x47; 188]).unwrap();
    owner
        .services()
        .call(move |store| {
            store.schedule_recording(id, &request, request.start)?;
            let recording = store.recording_job(id)?.expect("generated job");
            assert!(store.claim_recording(&recording)?);
            Ok(())
        })
        .await
        .unwrap();

    // Startup recovery is idempotent even if it sees the same terminal row again.
    recover(&owner.services()).await.unwrap();
    recover(&owner.services()).await.unwrap();
    let job = until(&owner, id, |job| job.status == Status::Partial).await;
    assert_eq!(job.bytes, 188);
    assert_eq!(job.message, "Interrupted when the app closed");
    let media = owner.recording_file(id).await.unwrap();
    assert_eq!(std::fs::read(media).unwrap(), [0x47; 188]);
    assert!(owner.drain_services());
    assert_eq!(EXPIRED_CAPTURE_NOTICES.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_reused_playlist_id_does_not_inherit_an_old_connection_allowance() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    automatic_streams(&owner);
    let request = seed(&owner, "https://example.test/generated.ts").await;
    owner
        .recordings
        .shared()
        .lock()
        .provider_limits
        .insert(request.source, 3);
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert_eq!(owner.recordings.shared().lock().limits[&request.source], 3);
    let source = SourceId(request.source);
    owner
        .services()
        .call(move |store| store.delete_source(source))
        .await
        .unwrap();
    let replacement = seed(&owner, "https://example.test/generated.ts").await;
    assert_eq!(replacement.source, request.source);
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert_eq!(
        owner.recordings.shared().lock().limits[&replacement.source],
        crate::recordings::DEFAULT_STREAMS
    );
    assert!(owner.drain_services());
}

#[tokio::test]
async fn an_isolated_recording_owner_can_restart_without_a_native_background_service() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    owner.start_recordings();
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !owner.recordings.shared().lock().ready {
        assert!(
            tokio::time::Instant::now() < ready_deadline,
            "isolated recording owner never became ready"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(owner.shutdown_recording_host());
    request.start = now();
    request.end = request.start + 20;
    let id = owner.schedule_recording(request).await.unwrap();
    until(&owner, id, |job| {
        job.status == Status::Recording && job.bytes >= 188
    })
    .await;
    owner.stop_recording(id).await.unwrap();
    until(&owner, id, |job| !job.status.active()).await;
    assert!(owner.drain_services());
}
struct MediaServer {
    url: String,
    stop: Arc<AtomicBool>,
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn server() -> MediaServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/generated.ts", listener.local_addr().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::clone(&stop);
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        while !shutdown.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut input = [0; 4096];
            let _ = stream.read(&mut input);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
            );
            let mut packet = [0u8; 188 * 8];
            for part in packet.as_chunks_mut::<188>().0.iter_mut() {
                part[0] = 0x47;
                part[1] = 0x1f;
                part[2] = 0xff;
                part[3] = 0x10;
            }
            for _ in 0..1000 {
                if shutdown.load(Ordering::SeqCst) || stream.write_all(&packet).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            break;
        }
    });
    MediaServer { url, stop }
}

#[tokio::test]
async fn a_reused_playlist_id_is_rejected_before_resolving_recording_media() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let request = seed(&owner, "https://example.test/generated.ts").await;
    let source = SourceId(request.source);
    let id = owner.schedule_recording(request.clone()).await.unwrap();
    owner
        .services()
        .call(move |store| store.delete_source(source))
        .await
        .unwrap();
    assert_eq!(
        seed(&owner, "https://example.test/generated.ts")
            .await
            .source,
        source.0
    );
    let job = owner
        .recording_jobs()
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.id == id)
        .unwrap();
    assert!(
        resolve(
            &owner.services(),
            owner.recordings.shared(),
            &job,
            &CancelToken::new()
        )
        .await
        .is_err()
    );
    let replacement = owner.schedule_recording(request.clone()).await.unwrap();
    assert_ne!(replacement, id);
    assert_eq!(
        owner.schedule_recording(request).await.unwrap(),
        replacement
    );
}
pub(super) async fn until(owner: &Runtime, id: JobId, accept: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..1000 {
        if let Some(job) = owner
            .recording_jobs()
            .await
            .unwrap()
            .into_iter()
            .find(|j| j.id == id)
            && accept(&job)
        {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "recording did not reach expected state: {:?}",
        owner.recording_jobs().await.unwrap()
    );
}

#[tokio::test]
async fn intent_is_idempotent_and_canceled_before_it_starts() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("catalog"));
    let request = seed(&owner, "https://example.test/generated.ts").await;
    let id = owner.schedule_recording(request.clone()).await.unwrap();
    assert_eq!(owner.schedule_recording(request).await.unwrap(), id);
    let snapshot = owner
        .recording_jobs()
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.id == id)
        .unwrap();
    owner.cancel_recording(id).await.unwrap();
    assert!(
        !owner
            .services()
            .call(move |s| s.claim_recording(&snapshot))
            .await
            .unwrap()
    );
    until(&owner, id, |j| j.status == Status::Canceled).await;
    assert!(owner.recording_file(id).await.is_err());
    owner.delete_recording(id).await.unwrap();
    assert!(owner.recording_jobs().await.unwrap().is_empty());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn a_replacement_recording_preparation_keeps_the_previous_checkpoint_authority() {
    use iptv_core::on_demand::Progress;

    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("catalog"));
    let mut request = seed(&owner, "https://example.test/generated.ts").await;
    request.start = now() - 60;
    request.end = now();
    let services = owner.services();
    let id = JobId(81);
    services
        .call(move |store| {
            store.schedule_recording(id, &request, request.start)?;
            assert!(store.transition_recording(
                id,
                Status::Scheduled,
                Status::Completed,
                188,
                "Recording finished",
            )?);
            Ok(())
        })
        .await
        .unwrap();
    std::fs::create_dir_all(media_directory(owner.data_dir())).unwrap();
    std::fs::write(path(&services, id, false), [0x47; 188]).unwrap();

    let previous = owner.open_recording(id).await.unwrap();
    // Prepare a replay but leave the previous source on screen until handoff.
    let replacement = owner.prepare_recording(id).await.unwrap();
    let latest = Progress::observed(12_000, Some(60_000), false);
    owner.save_recording_progress(id, &previous, latest);
    assert_eq!(owner.recording_progress(id).await.unwrap(), latest);
    drop(replacement);

    let resumed = Progress::observed(18_000, Some(60_000), false);
    owner.save_recording_progress(id, &previous, resumed);
    assert_eq!(owner.recording_progress(id).await.unwrap(), resumed);

    let replacement = owner.prepare_recording(id).await.unwrap();
    let current = owner.activate_recording(replacement).unwrap();
    owner.save_recording_progress(id, &previous, latest);
    assert_eq!(owner.recording_progress(id).await.unwrap(), resumed);
    owner.save_recording_progress(id, &current, latest);
    assert_eq!(owner.recording_progress(id).await.unwrap(), latest);
    owner.close_recording_playback();
    assert!(owner.drain_services());
}

#[tokio::test]
async fn record_stop_play_and_delete_preserve_real_media_and_its_lease() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("catalog"));
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    request.start = now();
    request.end = request.start + 20;
    let id = owner.schedule_recording(request).await.unwrap();
    // Hold the command until the worker has claimed the job.
    let cancel = owner.cancel_recording(id);
    until(&owner, id, |j| j.status == Status::Recording).await;
    assert!(
        cancel.await.is_err(),
        "a stale Cancel must not stop a claimed job"
    );
    assert!(owner.delete_recording(id).await.is_err());
    assert!(!owner.recordings.shared().lock().active[&id].1.is_canceled());
    let spool = path(&owner.services(), id, true);
    let media_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !std::fs::metadata(&spool).is_ok_and(|m| m.len() >= 188) {
        assert!(
            tokio::time::Instant::now() < media_deadline,
            "spool file never received 188 bytes (len={:?})",
            std::fs::metadata(&spool).ok().map(|m| m.len())
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    owner.stop_recording(id).await.unwrap();
    let job = until(&owner, id, |j| !j.status.active()).await;
    assert_eq!(job.status, Status::Completed, "{job:?}");
    let file = owner.recording_file(id).await.unwrap();
    assert!(std::fs::read(&file).unwrap().starts_with(&[0x47]));
    let source = owner.open_recording(id).await.unwrap();
    assert!(!source.public_only);
    let point = iptv_core::on_demand::Progress::observed(12_000, Some(60_000), false);
    owner.save_recording_progress(id, &source, point);
    assert_eq!(owner.recording_progress(id).await.unwrap(), point);
    let next = owner.open_recording(id).await.unwrap();
    let newer = iptv_core::on_demand::Progress::observed(18_000, Some(60_000), false);
    owner.save_recording_progress(id, &next, newer);
    owner.save_recording_progress(id, &source, point);
    assert_eq!(owner.recording_progress(id).await.unwrap(), newer);
    assert!(owner.delete_recording(id).await.is_err());
    owner.close_recording_playback();
    // Hold admission, queue deletion before a competing playback request, then
    // release it. A new reader cannot acquire a lease during the file awaits.
    let operation = owner.recordings.shared().media_ops.lock().await;
    let mut deleting = Box::pin(owner.delete_recording(id));
    let mut opening = Box::pin(owner.open_recording(id));
    std::future::poll_fn(|cx| {
        use std::future::Future;
        assert!(deleting.as_mut().poll(cx).is_pending());
        assert!(opening.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(operation);
    let (deleted, opened) = tokio::join!(deleting, opening);
    deleted.unwrap();
    assert!(opened.is_err());
    assert!(!file.exists());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn startup_retries_a_transient_catalog_failure_without_restarting_the_app() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("catalog");
    let owner = owner(&root);
    let request = seed(&owner, "https://example.test/generated.ts").await;
    let conn = rusqlite::Connection::open(root.join("iptv.sqlite")).unwrap();
    conn.pragma_update(None, "key", format!("x'{}'", "11".repeat(32)))
        .unwrap();
    conn.execute_batch("ALTER TABLE recording_jobs RENAME TO generated_unavailable_jobs")
        .unwrap();
    let state = owner.recordings.shared();
    let (tx, mut results) = tokio::sync::mpsc::unbounded_channel();
    *state.startup_recovery.lock().unwrap() = Some(tx);
    owner.start_recordings();
    let generation = state.execution().generation;
    // A retry wait alone can also mean that refreshing accounts failed.
    let first = tokio::time::timeout(Duration::from_secs(5), results.recv()).await;
    let ready = state.lock().ready;
    conn.execute_batch("ALTER TABLE generated_unavailable_jobs RENAME TO recording_jobs")
        .unwrap();
    drop(conn);
    if !matches!(first, Ok(Some(false))) || ready {
        assert!(owner.drain_services());
        panic!("expected failed recovery before restoration, got {first:?}, ready={ready}");
    }
    let retried = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(recovered) = results.recv().await {
            if recovered {
                return true;
            }
        }
        false
    })
    .await;
    if !matches!(retried, Ok(true)) {
        assert!(owner.drain_services());
        panic!("expected successful recovery in the original run, got {retried:?}");
    }
    let id = owner.schedule_recording(request).await.unwrap();
    assert_eq!(state.execution().generation, generation);
    assert!(owner.recordings.shared().lock().ready);
    owner.stop_recording(id).await.unwrap();
    assert!(owner.drain_services());
}

#[tokio::test]
async fn a_failed_final_name_keeps_partial_media_playable_and_recoverable() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("catalog");
    let owner = owner(&root);
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    request.start = now() + 2;
    request.end = now() + 20;
    let id = owner.schedule_recording(request).await.unwrap();
    let destination = path(&owner.services(), id, false);
    std::fs::create_dir_all(&destination).unwrap();
    until(&owner, id, |j| {
        j.status == Status::Recording && j.bytes >= 188
    })
    .await;
    owner.stop_recording(id).await.unwrap();
    let job = until(&owner, id, |j| j.status == Status::Partial).await;
    assert!(job.bytes >= 188);
    assert_eq!(
        owner.recording_file(id).await.unwrap().extension().unwrap(),
        "part"
    );
    owner.open_recording(id).await.unwrap();
    owner.close_recording_playback();
    std::fs::remove_dir(&destination).unwrap();
    recover(&owner.services()).await.unwrap();
    assert_eq!(owner.recording_file(id).await.unwrap(), destination);
    owner.delete_recording(id).await.unwrap();
}

#[tokio::test]
async fn restart_resumes_future_windows_and_never_claims_interrupted_media_is_complete() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("catalog");
    let first = owner(&root);
    let request = seed(&first, "https://example.test/generated.ts").await;
    let id = first.schedule_recording(request).await.unwrap();
    first
        .services()
        .call(move |s| {
            s.transition_recording(
                id,
                Status::Scheduled,
                Status::Recording,
                0,
                "Starting recording",
            )
        })
        .await
        .unwrap();
    std::fs::create_dir_all(media_directory(&root)).unwrap();
    std::fs::write(path(&first.services(), id, true), [0x47; 188]).unwrap();
    assert!(first.drain_services());
    drop(first);
    let second = owner(&root);
    second.start_recordings();
    let job = until(&second, id, |j| j.status == Status::Scheduled).await;
    assert_eq!(job.bytes, 188);
    assert!(path(&second.services(), id, true).is_file());
    assert!(second.recording_file(id).await.is_err());
    second.cancel_recording(id).await.unwrap();
    let retained = until(&second, id, |job| job.status == Status::Partial).await;
    assert_eq!(retained.bytes, 188);
    assert!(second.recording_file(id).await.unwrap().is_file());
    assert!(second.drain_services());
}

#[test]
fn duplicate_accounts_share_connections_and_unknown_limits_are_conservative() {
    let mut data = Data::default();
    data.accounts.insert(
        1,
        Account::Xtream("https://example.test".into(), "generated".into()),
    );
    data.accounts.insert(2, data.accounts[&1].clone());
    data.limits.insert(1, 2);
    data.limits.insert(2, 2);
    data.viewers.insert(0, data.lease(1));
    assert!(data.capacity(2, None));
    data.active
        .insert(JobId(1), (data.lease(2), CancelToken::new()));
    assert!(!data.capacity(1, None));
    assert!(
        data.capacity(1, Some(0)),
        "a retry retains the surface's lease"
    );
    data.provider_limits.insert(2, 1);
    assert!(!data.capacity(1, Some(0)));
    data.accounts.insert(3, Account::Unknown);
    assert!(
        !data.capacity(3, None),
        "unknown account association is conservative"
    );
    data.active.clear();
    data.viewers.clear();
    assert!(data.capacity(3, None));
    data.viewers.insert(1, data.lease(3));
    assert!(!data.capacity(3, None));
}

#[tokio::test]
async fn a_connection_conflict_fails_recording_without_stopping_the_viewer() {
    use std::sync::atomic::AtomicUsize;
    static CAPACITY_FAILURE_NOTICES: AtomicUsize = AtomicUsize::new(0);
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().join("catalog"), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.recording_failed = |reason| {
        assert_eq!(reason, crate::RecordingFailure::Unexpected);
        CAPACITY_FAILURE_NOTICES.fetch_add(1, Ordering::Relaxed);
    };
    let owner = Runtime::new(ports);
    owner.start_services();
    one_stream(&owner);
    let mut request = seed(&owner, "https://example.test/generated.ts").await;
    assert!(owner.reserve_viewing(0, SourceId(request.source)));
    request.start = now() + 2;
    request.end = now() + 20;
    let id = owner.schedule_recording(request).await.unwrap();
    let job = until(&owner, id, |j| j.status == Status::Failed).await;
    assert!(job.message.contains("connection"));
    assert_eq!(owner.recordings.shared().lock().viewers.len(), 1);
    assert!(owner.drain_services());
    assert_eq!(CAPACITY_FAILURE_NOTICES.load(Ordering::Relaxed), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_host_captures_after_its_ui_owner_is_drained_and_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    std::fs::create_dir_all(&root).unwrap();
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let owner = Runtime::new(ports.clone());
    owner.start_services();
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    request.start = now() + 2;
    request.end = request.start + 3;
    let id = owner.schedule_recording(request).await.unwrap();
    let state = owner.recordings.shared().clone();
    assert!(owner.drain_services());
    drop(owner);
    let services = state.host.lock().unwrap().as_ref().unwrap().accept();
    // Native scheduler publication is the acknowledgement; elapsed time is
    // only a watchdog, never evidence that a capture has finished.
    {
        let (observed, _) = state
            .changed
            .wait_timeout_while(state.lock(), Duration::from_secs(12), |data| {
                !data
                    .jobs
                    .iter()
                    .any(|job| job.id == id && !job.status.active())
            })
            .unwrap();
        let published = observed.jobs.iter().find(|job| job.id == id);
        assert_eq!(
            published.map(|job| job.status),
            Some(Status::Completed),
            "background capture publication: bytes={:?}, reason={:?}, worker_reserved={}",
            published.map(|job| job.bytes),
            published.map(|job| &job.message),
            observed.active.contains_key(&id),
        );
        assert_eq!(observed.jobs.iter().filter(|job| job.id == id).count(), 1);
        assert!(observed.viewers.is_empty());
    }
    let job = services
        .read(move |store| store.recording_job(id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job.status, Status::Completed);
    assert!(job.bytes >= 188);
    assert!(path(&services, id, false).is_file());
    assert!(state.lock().viewers.is_empty());
    // Scheduler publication can read the committed row before the capture task
    // records its post-commit observation. Stop joins that task before inspecting
    // its complete history; observing Completed alone does not join the worker.
    assert!(state.stop());
    #[cfg(feature = "test-support")]
    {
        let history = host::operation_history(&root);
        let phases: Vec<_> = history
            .iter()
            .filter(|event| event.job == id)
            .map(|event| event.phase)
            .collect();
        let claimed = phases
            .iter()
            .position(|phase| *phase == "recording claimed")
            .expect("actual capture claim observed");
        let drained = phases
            .iter()
            .position(|phase| *phase == "capture worker drained")
            .expect("actual worker drain observed");
        let committed = phases
            .iter()
            .position(|phase| *phase == "completion committed Completed")
            .expect("actual terminal commit observed");
        assert!(claimed < drained && drained < committed, "{phases:?}");
    }
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn native_host_stop_joins_an_in_flight_account_refresh_and_closes_its_store() {
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().join("generated-app"), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let owner = Runtime::new(ports);
    owner.start_services();
    seed(&owner, "http://example.test/generated.ts").await;
    let refresh = crate::TestGate::new();
    let state = owner.recordings.shared().clone();
    *state.account_refresh.lock().unwrap() = Some(refresh.0.clone());
    owner.start_recordings();
    assert!(refresh.wait_entered(Duration::from_secs(30)));
    // Cancellation can advance the scheduler to store retirement while the
    // held refresh still owns its connection.
    assert_eq!(
        state.lock().shutdown_phase,
        ShutdownPhase::StartupRefreshAccounts
    );
    let host = state.host.lock().unwrap().as_ref().unwrap().clone();
    // A caller can exhaust its wait budget while a store request is still
    // running. The host must acknowledge shutdown when that request leaves.
    host.hooks.set_drain_limit(Some(Duration::ZERO));
    let admission_closed = host.hooks.observe_admission_close();
    let stopping = state.clone();
    let diag = tokio::task::spawn_blocking(move || {
        let generation = stopping.request_shutdown().unwrap();
        assert!(admission_closed.wait_entered(Duration::from_secs(5)));
        assert!(stopping.wait_for_shutdown_phase(
            ShutdownPhase::RetiringServiceReaderBarrier,
            Duration::from_secs(5),
        ));
        stopping.wait_for_shutdown(generation, Duration::ZERO)
    })
    .await
    .unwrap();
    assert!(
        !diag.stopped,
        "stop cannot acknowledge while account refresh owns its connection ({diag:?})"
    );
    assert!(
        diag.canceled_generation > diag.completed_generation,
        "{diag:?}"
    );
    assert_eq!(
        diag.phase,
        ShutdownPhase::RetiringServiceReaderBarrier.as_str()
    );
    refresh.release();
    assert!(
        tokio::task::spawn_blocking(move || state.stop())
            .await
            .unwrap()
    );
    assert!(!host.has_open_connections());
    assert!(!host.accept().is_current());
    assert!(
        owner.services().is_current(),
        "the UI store is still running"
    );
    assert!(owner.drain_services());
}

/// Regression guard / control: draining a UI `submit_import` pipeline and then
/// stopping the same-root native background recording host closes both stores
/// cleanly with zero open connections.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn same_root_ui_import_drain_and_background_host_stop_close_cleanly() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([18; 32]))
    });
    ports.background_recordings = true;
    let owner = Runtime::new(ports);
    owner.start_services();
    owner.start_recordings();

    let state = owner.recordings.shared().clone();
    let host = state.host.lock().unwrap().as_ref().unwrap().clone();

    crate::imports::drain_held_ui_import(&owner);

    let stop_root = root.clone();
    let diag = tokio::task::spawn_blocking(move || {
        crate::recordings::host::stop_background_host_with_diagnostics(&stop_root)
    })
    .await
    .unwrap();
    assert!(
        diag.stopped,
        "background recording host should stop cleanly ({diag:?})"
    );
    assert_eq!(diag.completed_generation, diag.canceled_generation);
    assert_eq!(diag.phase, ShutdownPhase::Completed.as_str());
    assert!(!host.has_open_connections());
    assert!(!owner.store.has_open_connections());
}

/// Regression guard / control: after draining a UI `submit_import` pipeline on
/// the same root, stopping a background recording host with a held
/// `account_refresh` reports `retiring-service:reader-barrier` deterministically
/// and completes cleanly once released.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn same_root_ui_import_drain_and_held_account_refresh_reports_reader_barrier_subphase() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([19; 32]))
    });
    ports.background_recordings = true;
    let owner = Runtime::new(ports);
    owner.start_services();
    seed(&owner, "http://example.test/generated.ts").await;

    let refresh = crate::TestGate::new();
    let state = owner.recordings.shared().clone();
    *state.account_refresh.lock().unwrap() = Some(refresh.0.clone());
    owner.start_recordings();
    assert!(refresh.wait_entered(Duration::from_secs(30)));
    let host = state.host.lock().unwrap().as_ref().unwrap().clone();

    crate::imports::drain_held_ui_import(&owner);

    let admission_closed = host.hooks.observe_admission_close();
    let stopping = state.clone();
    let (generation, diag) = tokio::task::spawn_blocking(move || {
        let generation = stopping.request_shutdown().unwrap();
        assert!(admission_closed.wait_entered(Duration::from_secs(5)));
        assert!(stopping.wait_for_shutdown_phase(
            ShutdownPhase::RetiringServiceReaderBarrier,
            Duration::from_secs(5),
        ));
        let diag = stopping.wait_for_shutdown(generation, Duration::ZERO);
        (generation, diag)
    })
    .await
    .unwrap();
    assert!(
        !diag.stopped,
        "stop cannot complete while account refresh holds reader ({diag:?})"
    );
    assert_eq!(diag.active_captures, 0);
    assert_eq!(
        diag.phase,
        ShutdownPhase::RetiringServiceReaderBarrier.as_str()
    );

    refresh.release();
    let finished_diag = tokio::task::spawn_blocking(move || {
        state.wait_for_shutdown(generation, Duration::from_secs(5))
    })
    .await
    .unwrap();
    assert!(
        finished_diag.stopped,
        "released generation should complete cleanly ({finished_diag:?})"
    );
    assert_eq!(
        finished_diag.completed_generation,
        finished_diag.canceled_generation
    );
    assert_eq!(finished_diag.phase, ShutdownPhase::Completed.as_str());
    assert!(!host.has_open_connections());
    assert!(!owner.store.has_open_connections());
}

#[test]
fn mobile_handoff_reserves_all_returning_surfaces_before_any_reconnect() {
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().join("generated-app"), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let state = host::acquire(&ports);
    {
        let mut data = state.lock();
        data.accounts.insert(1, Account::Unknown);
        data.limits.insert(1, 2);
        let lease = data.lease(1);
        data.viewers.insert(0, lease.clone());
        data.viewers.insert(1, lease);
    }
    host::suspend_viewing(&ports.directory);
    assert!(state.lock().viewers.is_empty());
    {
        let mut data = state.lock();
        let lease = data.lease(1);
        data.active.insert(JobId(90), (lease, CancelToken::new()));
    }
    assert!(!host::resume_viewing(&ports.directory));
    assert!(
        state.lock().viewers.is_empty(),
        "a partial return must roll back before native reconnect"
    );
    state.lock().active.clear();
    assert!(host::resume_viewing(&ports.directory));
    assert_eq!(state.lock().viewers.len(), 2);
}
#[test]
fn a_drained_ui_cannot_release_its_successors_viewing_lease() {
    let directory = tempfile::tempdir().unwrap();
    let mut ports = crate::Ports::new(directory.path().join("generated-app"), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let old = Runtime::new(ports.clone());
    old.start_services();
    old.reserve_viewing(0, SourceId(1));
    old.drain_services();
    let new = Runtime::new(ports);
    new.start_services();
    assert!(new.reserve_viewing(0, SourceId(1)));
    old.release_viewing(0);
    drop(old);
    assert!(new.recordings.shared().lock().viewers.contains_key(&0));
    new.drain_services();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cold_native_host_resumes_a_spool_without_constructing_another_ui() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let first = owner(&root);
    let media = server();
    let mut request = seed(&first, &media.url).await;
    request.start = now() + 2;
    request.end = request.start + 60;
    let id = first.schedule_recording(request).await.unwrap();
    assert!(first.drain_services());
    drop(first);
    // Synthetic interrupted-process state: an acknowledged Recording row and
    // a complete packet followed by a torn packet in its private spool.
    let mut store = iptv_store_sqlite::Store::open_encrypted(
        root.join("iptv.sqlite"),
        &iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]),
    )
    .unwrap();
    assert!(
        store
            .transition_recording(
                id,
                Status::Scheduled,
                Status::Recording,
                0,
                "Starting recording"
            )
            .unwrap()
    );
    drop(store);
    std::fs::create_dir_all(media_directory(&root)).unwrap();
    let spool = media_directory(&root).join(format!("{}.part", id.0));
    std::fs::write(&spool, [0x47; 200]).unwrap();
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    host::start_background_host(ports.clone()).unwrap();
    let state = host::acquire(&ports);
    let services = state.host.lock().unwrap().as_ref().unwrap().accept();
    // Native startup and filesystem work can exceed a three-second window on
    // Windows CI. Observe actual appended media, then stop this one capture;
    // neither a fixed sleep nor wall-clock setup speed is the behavior here.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::fs::metadata(&spool).is_ok_and(|meta| meta.len() / 188 <= 1) {
        assert!(
            std::time::Instant::now() < deadline,
            "capture did not append media"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let stop = state.lock().active.get(&id).map(|(_, token)| token.clone());
    if let Some(stop) = stop {
        stop.cancel();
    }
    let job = loop {
        let job = services
            .read(move |store| store.recording_job(id))
            .await
            .unwrap()
            .unwrap();
        if !job.status.active() {
            break job;
        }
        assert!(std::time::Instant::now() < deadline, "capture did not stop");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(
        job.status,
        Status::Partial,
        "a recovered gap must not be presented as complete"
    );
    assert!(
        job.bytes > 188,
        "capture must append new media after process restart"
    );
    assert_eq!(job.bytes % 188, 0);
    assert!(!spool.exists());
    assert!(path(&services, id, false).is_file());
    assert!(state.stop());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_surviving_ui_and_a_restarted_host_keep_one_recording_budget() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("generated-app");
    let mut ports = crate::Ports::new(root.clone(), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.background_recordings = true;
    let owner = Runtime::new(ports.clone());
    owner.start_services();
    one_stream(&owner);
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    owner.start_recordings();
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !owner.recordings.shared().lock().ready {
        assert!(
            tokio::time::Instant::now() < ready_deadline,
            "background recording host never became ready"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(owner.reserve_viewing(0, SourceId(request.source)));
    let first_services = owner
        .recordings
        .shared()
        .host
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .accept();
    assert!(owner.shutdown_recording_host());
    assert!(
        !first_services.is_current(),
        "old store epoch must close before a successor opens"
    );
    // The OS restarts its native service while this exact UI Runtime survives.
    host::start_background_host(ports.clone()).unwrap();
    let restarted = host::acquire(&ports);
    assert!(Arc::ptr_eq(owner.recordings.shared(), &restarted));
    assert!(restarted.lock().viewers.contains_key(&0));
    owner.release_viewing(0);
    assert!(restarted.lock().viewers.is_empty());
    request.start = now();
    request.end = request.start + 20;
    let id = owner.schedule_recording(request.clone()).await.unwrap();
    until(&owner, id, |job| {
        job.status == Status::Recording && job.bytes >= 188
    })
    .await;
    assert!(
        !owner.reserve_viewing(0, SourceId(request.source)),
        "a surviving UI cannot bypass its restarted host's active recording lease"
    );
    owner.stop_recording(id).await.unwrap();
    let job = until(&owner, id, |job| !job.status.active()).await;
    assert!(job.bytes >= 188);
    assert!(owner.shutdown_recording_host());
    assert!(owner.drain_services());
}

#[tokio::test]
async fn accepting_a_recording_needs_the_background_host_before_it_returns() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    let request = seed(&owner, "https://example.test/generated.ts").await;
    assert!(!owner.recording_background_needed());
    let id = owner.schedule_recording(request).await.unwrap();
    assert!(owner.recording_background_needed());
    assert!(
        owner
            .recording_snapshot()
            .iter()
            .any(|job| job.id == id && job.status == Status::Scheduled)
    );
    owner.stop_recording(id).await.unwrap();
    assert!(owner.drain_services());
}

#[derive(Default)]
struct PublicationGate {
    entered: AtomicBool,
    released: Mutex<bool>,
    changed: Condvar,
}
static PUBLICATION_GATE: Mutex<Option<Arc<PublicationGate>>> = Mutex::new(None);
fn blocking_publication(active: bool) {
    if !active {
        return;
    }
    let gate = PUBLICATION_GATE.lock().unwrap().clone();
    if let Some(gate) = gate {
        gate.entered.store(true, Ordering::SeqCst);
        let released = gate.released.lock().unwrap();
        let _ = gate
            .changed
            .wait_timeout_while(released, Duration::from_secs(10), |released| !*released)
            .unwrap();
    }
}
struct ReleasePublication(Arc<PublicationGate>);
impl Drop for ReleasePublication {
    fn drop(&mut self) {
        *self.0.released.lock().unwrap() = true;
        self.0.changed.notify_all();
        *PUBLICATION_GATE.lock().unwrap() = None;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_capture_waits_for_the_host_without_blocking_the_ui_executor() {
    let directory = tempfile::tempdir().unwrap();
    let gate = Arc::new(PublicationGate::default());
    *PUBLICATION_GATE.lock().unwrap() = Some(gate.clone());
    let release = ReleasePublication(gate.clone());
    let mut ports = crate::Ports::new(directory.path().join("generated-app"), |_| {
        Ok(iptv_store_sqlite::DatabaseKey::from_bytes([17; 32]))
    });
    ports.recording_schedule = blocking_publication;
    let owner = Runtime::new(ports);
    owner.start_services();
    let mut request = seed(&owner, "https://example.test/generated.ts").await;
    // The seed ends two hours from now. Keep the real space check small.
    request.start = now();
    request.end = request.start + 20;
    let end = request.end;
    let mut accepted = Box::pin(owner.schedule_recording(request));
    tokio::select! {
        result=&mut accepted=>panic!("capture acknowledged before the host applied it: {result:?}"),
        _=async {while !gate.entered.load(Ordering::SeqCst) {tokio::time::sleep(Duration::from_millis(10)).await;}}=>{},
        _=tokio::time::sleep(Duration::from_secs(3))=>panic!("the host was not told"),
    }
    let jobs = owner
        .services()
        .read(|store| store.recording_jobs())
        .await
        .unwrap();
    assert_eq!(
        jobs.len(),
        1,
        "intent is durable while the host call is still blocked"
    );
    assert_eq!(jobs[0].request.end, end);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), accepted.as_mut())
            .await
            .is_err(),
        "the UI executor must remain responsive while acceptance stays pending"
    );
    drop(release);
    let id = accepted.await.unwrap();
    assert_eq!(owner.recording_snapshot()[0].id, id);
    assert!(owner.drain_services());
}

async fn protect_recording(owner: &Runtime, request: &Request) -> iptv_core::parental::Target {
    use iptv_core::parental::{Pin, Target};
    let mut settings = (*owner.settings()).clone();
    settings
        .set("parental.live_enabled", iptv_settings::Value::Bool(true))
        .unwrap();
    *owner.services().shared_settings().write().unwrap() = Some(Arc::new(settings));
    owner
        .parental_change_pin(None, Pin::parse("2468").unwrap())
        .await
        .unwrap();
    let target = Target::live(request.source, request.channel.as_str());
    let source = SourceId(request.source);
    let channel = ContentId::from_stored(request.channel.clone());
    owner
        .services()
        .call(move |store| store.set_blocked(source, &channel, true))
        .await
        .unwrap();
    owner
        .parental_authorize(target.clone(), Pin::parse("2468").unwrap())
        .await
        .unwrap();
    target
}

#[tokio::test(flavor = "current_thread")]
async fn a_queued_recording_rechecks_the_grant_in_the_accepting_writer() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let request = seed(&owner, "https://example.test/generated.ts").await;
    let initial = request.clone();
    let services = owner.services();
    services
        .call(move |store| {
            store.schedule_recording(JobId(951), &initial, now())?;
            Ok(())
        })
        .await
        .unwrap();
    let target = protect_recording(&owner, &request).await;
    let admission = owner.recording_admission(&request, None).await.unwrap();
    let (entered, arrived) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let writer = services.call(move |_| {
        entered.send(()).unwrap();
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    arrived.recv_timeout(Duration::from_secs(2)).unwrap();
    let accepted = admission.clone();
    let duplicate = request.clone();
    let scheduling = services.call(move |store| {
        store.schedule_recording_checked(JobId(954), &duplicate, now(), |store| {
            accepted.authorize(store, RECORDING_ACCESS_CHANGED)
        })
    });
    owner.parental_lock();
    release.send(()).unwrap();
    writer.await.unwrap();
    assert!(scheduling.await.is_err());
    services
        .read(move |store| {
            assert_eq!(store.recording_jobs()?.len(), 1);
            Ok(())
        })
        .await
        .unwrap();
    // A fresh unlock admits the legacy blocked channel; the raw store still cannot.
    owner
        .parental_authorize(target, iptv_core::parental::Pin::parse("2468").unwrap())
        .await
        .unwrap();
    let admission = owner.recording_admission(&request, None).await.unwrap();
    assert_eq!(
        services
            .call(move |store| store.schedule_recording_checked(
                JobId(957),
                &request,
                now(),
                |store| admission.authorize(store, STALE_RECORDING_TARGET)
            ))
            .await
            .unwrap(),
        JobId(951)
    );
    assert!(owner.drain_services());
}

#[tokio::test(flavor = "current_thread")]
async fn recording_admission_cannot_follow_a_reused_numeric_source() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let request = seed(&owner, "https://example.test/generated.ts").await;
    let admission = owner.recording_admission(&request, None).await.unwrap();
    let source = SourceId(request.source);
    // A separate command was captured before the parental continuation.
    let mut immediate = request.clone();
    immediate.start = now() - 30;
    immediate.end = now() + 120;
    let captured = iptv_core::recording::AiringTarget {
        original: immediate.clone(),
        incarnation: admission.incarnation.clone(),
        listing: iptv_core::recording::AiringListing::Unlisted,
    };
    let config = owner
        .services()
        .call(move |store| {
            let config = store.source(source)?.unwrap().source;
            store.delete_source(source)?;
            Ok(config)
        })
        .await
        .unwrap();
    let deleted = owner
        .schedule_capture(
            immediate.clone(),
            CaptureSelection::Airing(captured.clone()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        deleted.recording_request_refusal(),
        Some(iptv_core::recording::RequestRefusal::StaleAiring)
    );

    owner.services().call(move |store| {
        assert_eq!(store.add_source(&config)?, source);
        let parsed = iptv_providers::m3u::parse_m3u("#EXTM3U\n#EXTINF:-1 tvg-id=\"generated\",Generated channel\nhttps://example.test/generated.ts\n");
        store.replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
    }).await.unwrap();
    let stale = owner
        .schedule_capture(immediate, CaptureSelection::Airing(captured))
        .await
        .unwrap_err();
    assert_eq!(
        stale.recording_request_refusal(),
        Some(iptv_core::recording::RequestRefusal::StaleAiring)
    );
    let writer = owner
        .services()
        .call(move |store| {
            store.schedule_recording_checked(JobId(961), &request, now(), |store| {
                admission.authorize(store, STALE_RECORDING_TARGET)
            })
        })
        .await;
    assert!(matches!(
        writer,
        Err(iptv_store_sqlite::StoreError::Unavailable(
            STALE_RECORDING_TARGET
        ))
    ));
    assert!(
        owner
            .services()
            .read(|store| store.recording_jobs())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(owner.drain_services());
}

#[tokio::test(flavor = "current_thread")]
async fn recording_file_and_relay_reject_relock_after_their_last_service_await() {
    for stage in ["file", "relay"] {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let request = seed(&owner, "https://example.test/generated.ts").await;
        let id = JobId(971);
        let staged = request.clone();
        owner
            .services()
            .call(move |store| {
                store.schedule_recording(id, &staged, now())?;
                assert!(store.transition_recording(
                    id,
                    Status::Scheduled,
                    Status::Completed,
                    188,
                    "Synthetic retained media"
                )?);
                Ok(())
            })
            .await
            .unwrap();
        std::fs::create_dir_all(media_directory(owner.data_dir())).unwrap();
        std::fs::write(path(&owner.services(), id, false), [0x47; 188]).unwrap();
        protect_recording(&owner, &request).await;
        let (arrived, waiting) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        *owner
            .recordings
            .shared()
            .playback_completion
            .lock()
            .unwrap() = Some((stage, arrived, held));
        let opening = async {
            if stage == "file" {
                owner.recording_file(id).await.map(drop)
            } else {
                owner.open_recording(id).await.map(drop)
            }
        };
        tokio::pin!(opening);
        tokio::select! {
            result = &mut opening => panic!("{stage} passed the completion hold: {result:?}"),
            arrived = tokio::time::timeout(Duration::from_secs(5), waiting) => arrived.unwrap().unwrap(),
        }
        owner.parental_lock();
        release.send(()).unwrap();
        assert!(
            opening.await.is_err(),
            "{stage} must not return a revoked capability"
        );
        assert!(
            owner.recordings.shared().playback.lock().unwrap().is_none(),
            "an unaccepted relay must not acquire the playback lease"
        );
        assert!(owner.drain_services());
    }
}

async fn capture_accepted_media(owner: &Runtime, id: JobId) {
    until(owner, id, |job| job.status == Status::Recording).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !std::fs::metadata(path(&owner.services(), id, true)).is_ok_and(|m| m.len() >= 188) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("accepted capture writes actual transport packets");
    owner.stop_recording(id).await.unwrap();
    let retained = until(owner, id, |job| !job.status.active()).await;
    assert_eq!(retained.status, Status::Completed, "{retained:?}");
    assert!(retained.bytes >= 188);
    assert!(
        std::fs::read(path(&owner.services(), id, false))
            .unwrap()
            .starts_with(&[0x47])
    );
    // Retained recording authority is distinct from acquiring a playback grant.
    assert!(owner.recording_file(id).await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn an_unlocked_legacy_blocked_recording_captures_after_the_viewer_relocks() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    let target = protect_recording(&owner, &request).await;
    request.start = now();
    request.end = now() + 60;
    let id = owner.schedule_recording(request.clone()).await.unwrap();
    owner.parental_lock();
    assert!(owner.parental_check(&target).await.is_err());
    assert!(
        owner.schedule_recording(request).await.is_err(),
        "new requests still need a current unlock"
    );
    capture_accepted_media(&owner, id).await;
    assert!(owner.drain_services());
}

#[test]
fn cast_claim_replaces_main_viewer_and_counts_until_release() {
    let owner = Runtime::new(crate::Ports::for_tests());
    let source = SourceId(9);
    assert!(owner.reserve_viewing(0, source));
    let claim = owner
        .reserve_cast_viewing(source)
        .expect("replace the local viewer");
    owner.release_viewing(0);
    assert!(!owner.reserve_viewing(0, source));
    assert!(owner.reserve_cast_viewing(source).is_none());
    drop(claim);
    assert!(owner.reserve_viewing(0, source));
}

/// An allowance the shown playlist's account reports holds for the next
/// admission at once: the periodic context sync (a UI timer) can come
/// later than a multiview pick that follows the report.
#[tokio::test]
async fn a_raised_allowance_admits_the_next_stream_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(&directory.path().join("generated-app"));
    automatic_streams(&owner);
    let media = server();
    let request = seed(&owner, &media.url).await;
    let source = SourceId(request.source);
    crate::stored::note_shown(&owner, Some(source));
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    // Playing before the account reports, as multiview's first tile.
    assert!(owner.reserve_viewing(0, source));
    owner.emit(crate::RuntimeEvent::AccountStreams(Some(1)));
    owner.sync_recording_contexts();
    assert!(
        !owner.live_viewing_fits(None, source, "generated-other"),
        "one stream at once, taken"
    );
    owner.emit(crate::RuntimeEvent::AccountStreams(Some(2)));
    assert_eq!(owner.streams_at_once(source), 2);
    assert!(
        owner.live_viewing_fits(None, source, "generated-other"),
        "a second stream fits once two are allowed"
    );
}

#[tokio::test]
async fn account_streams_updates_catalog_and_recording_admission_before_the_event_sink() {
    let directory = tempfile::tempdir().unwrap();
    let owner = Rc::new(owner(&directory.path().join("generated-app")));
    automatic_streams(&owner);
    let media = server();
    let request = seed(&owner, &media.url).await;
    let source = SourceId(request.source);
    crate::stored::note_shown(&owner, Some(source));
    refresh_accounts(&owner.services(), owner.recordings.shared())
        .await
        .unwrap();
    assert!(owner.reserve_viewing(0, source));
    owner.emit(crate::RuntimeEvent::AccountStreams(Some(1)));
    assert!(!owner.live_viewing_fits(None, source, "generated-other"));

    let observed = Rc::new(Cell::new(false));
    let in_sink = Rc::clone(&observed);
    let runtime = Rc::downgrade(&owner);
    owner.bind(move |event| {
        assert!(matches!(
            event,
            crate::RuntimeEvent::AccountStreams(Some(2))
        ));
        let runtime = runtime.upgrade().unwrap();
        assert_eq!(runtime.account_limit(), Some(2));
        assert_eq!(runtime.recorded_provider_limit(source), Some(2));
        assert!(runtime.live_viewing_fits(None, source, "generated-other"));
        in_sink.set(true);
    });

    owner.emit(crate::RuntimeEvent::AccountStreams(Some(2)));

    assert!(observed.get());
    owner.unbind();
}

#[test]
fn stop_diagnostics_report_generations_and_phase_on_timeout_and_completion() {
    let missing = tempfile::tempdir().unwrap();
    let unregistered = host::stop_background_host_with_diagnostics(missing.path());
    assert!(unregistered.stopped);
    assert_eq!(unregistered.canceled_generation, 0);
    assert_eq!(unregistered.completed_generation, 0);
    assert_eq!(unregistered.phase, "not-registered");
    assert_eq!(unregistered.active_captures, 0);

    let state = State::default();
    let idle = state.stop_with_limit_diagnostics(Duration::from_millis(5));
    assert!(idle.stopped);
    assert_eq!(idle.canceled_generation, 0);
    assert_eq!(idle.completed_generation, 0);
    assert_eq!(idle.phase, "idle");

    // Simulate a started run stuck in JoiningActiveTasks with an active capture.
    {
        let mut execution = state.execution();
        execution.started = true;
        execution.generation = 3;
        execution.shutdown = CancelToken::new();
    }
    {
        let mut data = state.lock();
        data.completed_run = 2;
        data.shutdown_phase = ShutdownPhase::JoiningActiveTasks;
        let lease = data.lease(1);
        data.active.insert(JobId(7), (lease, CancelToken::new()));
    }

    let timed_out = state.stop_with_limit_diagnostics(Duration::from_millis(10));
    assert!(!timed_out.stopped);
    assert_eq!(timed_out.canceled_generation, 3);
    assert_eq!(timed_out.completed_generation, 2);
    assert_eq!(timed_out.phase, "joining-active-tasks");
    assert_eq!(timed_out.active_captures, 1);
    assert!(
        state.execution().shutdown.is_canceled(),
        "stop must cancel the active execution token"
    );
    let formatted = format!("{timed_out:?}");
    assert!(formatted.contains("stopped: false"), "{formatted}");
    assert!(formatted.contains("canceled_generation: 3"), "{formatted}");
    assert!(formatted.contains("completed_generation: 2"), "{formatted}");
    assert!(
        formatted.contains("phase: \"joining-active-tasks\""),
        "{formatted}"
    );
    assert!(formatted.contains("active_captures: 1"), "{formatted}");

    // Once completed_run catches up, stop reports completion.
    {
        let mut data = state.lock();
        data.active.clear();
        data.completed_run = 3;
        data.shutdown_phase = ShutdownPhase::Completed;
    }
    let completed = state.stop_with_limit_diagnostics(Duration::from_millis(10));
    assert!(completed.stopped);
    assert_eq!(completed.canceled_generation, 3);
    assert_eq!(completed.completed_generation, 3);
    assert_eq!(completed.phase, "completed");
    assert_eq!(completed.active_captures, 0);
}

#[test]
fn an_unstarted_recorder_answers_the_background_query_immediately() {
    use std::task::{Context, Poll, Waker};

    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let mut answer = std::pin::pin!(owner.wait_for_recording_background());
    assert_eq!(
        answer
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(crate::model::RecordingBackground::NotNeeded)
    );
}

#[test]
fn recorder_status_probe_leaves_a_starting_generation_running() {
    use crate::model::RecordingBackground::{NotNeeded, Unknown};

    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let state = owner.recordings.shared();
    {
        let mut execution = state.execution();
        execution.started = true;
        execution.generation = 1;
    }

    assert_eq!(owner.recording_background(), Unknown);
    assert!(!owner.recording_background_needed());
    assert!(!state.execution().shutdown.is_canceled());

    state.lock().ready = true;
    assert_eq!(owner.recording_background(), NotNeeded);
    assert!(!owner.recording_background_needed());
    assert!(!state.execution().shutdown.is_canceled());

    assert!(owner.request_recording_host_shutdown_if_idle());
    assert!(state.execution().shutdown.is_canceled());

    // This synthetic generation has no worker to acknowledge cancellation.
    let mut data = state.lock();
    data.completed_run = 1;
    data.stopped = true;
}

#[tokio::test]
async fn idle_shutdown_rechecks_recording_intent_published_after_the_close_decision() {
    use crate::model::RecordingBackground::NotNeeded;

    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let request = seed(&owner, "https://example.test/generated.ts").await;
    owner.start_recordings();
    assert_eq!(owner.wait_for_recording_background().await, NotNeeded);

    let id = owner.schedule_recording(request).await.unwrap();
    let state = owner.recordings.shared();
    assert!(!owner.request_recording_host_shutdown_if_idle());
    assert_eq!(owner.shutdown_recording_host_if_idle(), None);
    assert!(!state.execution().shutdown.is_canceled());
    assert!(state.lock().jobs.iter().any(|job| job.id == id));
    assert!(owner.shutdown_recording_host());
    assert!(owner.drain_services());
}

#[test]
fn an_active_reservation_prevents_idle_shutdown_before_it_claims_the_job() {
    let state = State::default();
    {
        let mut execution = state.execution();
        execution.started = true;
        execution.generation = 1;
    }
    let id = JobId(1);
    {
        let mut data = state.lock();
        let lease = data.lease(1);
        data.active.insert(id, (lease, CancelToken::new()));
    }

    assert_eq!(state.request_idle_shutdown(), None);
    assert!(!state.execution().shutdown.is_canceled());
    state.lock().active.remove(&id);
    assert_eq!(state.request_idle_shutdown(), Some(1));
    assert!(state.execution().shutdown.is_canceled());
}

#[test]
fn update_retirement_refuses_an_active_reservation_before_the_job_is_published() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    assert_eq!(owner.shutdown_recording_host_for_update(), Some(true));

    let state = owner.recordings.shared();
    {
        let mut execution = state.execution();
        execution.started = true;
        execution.generation = 1;
    }
    let id = JobId(1);
    {
        let mut data = state.lock();
        data.ready = true;
        let lease = data.lease(1);
        data.active.insert(id, (lease, CancelToken::new()));
    }

    assert!(!owner.recording_background_needed());
    assert_eq!(owner.shutdown_recording_host_for_update(), None);
    assert!(!state.execution().shutdown.is_canceled());

    let mut data = state.lock();
    data.active.remove(&id);
    data.completed_run = 1;
    data.stopped = true;
}

#[tokio::test]
async fn a_missing_guide_listing_is_refused_at_the_accepting_write() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner(directory.path());
    let media = server();
    let mut request = seed(&owner, &media.url).await;
    request.start = now() - 30;
    request.end = now() + 120;
    let source = SourceId(request.source);
    let target = iptv_core::recording::AiringTarget {
        original: request.clone(),
        incarnation: owner
            .services()
            .read(move |s| s.source_incarnation(source))
            .await
            .unwrap(),
        listing: iptv_core::recording::AiringListing::Title(request.title.clone()),
    };
    request.start = now();
    let channel = CaptureSelection::Channel {
        original: request.clone(),
        incarnation: target.incarnation.clone(),
    };
    let err = owner
        .schedule_capture(request.clone(), CaptureSelection::Airing(target))
        .await
        .unwrap_err();
    assert_eq!(
        err.recording_request_refusal(),
        Some(iptv_core::recording::RequestRefusal::StaleAiring)
    );
    assert!(owner.recording_jobs().await.unwrap().is_empty());

    let id = owner
        .schedule_capture(request.clone(), channel)
        .await
        .unwrap();
    let saved = owner.recording_jobs().await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].id, &saved[0].request), (id, &request));
    owner.stop_recording(id).await.unwrap();
    assert!(owner.drain_services());
}
