//! A real refresh is held after reading its guide, then released after repair.
//! Public native APIs and generated HTTP fixtures exercise the publication fence.
#![cfg(feature = "test-support")]

use iptv_core::guide::Listing;
use iptv_library::{
    Choice,
    guide_repair::{Effective, FeedEdit, OperationPhase, Request, Target},
    inspection::{ChannelRef, Query, TimeWindow},
};
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_runtime::{LocalTask, Ports, Runtime, RuntimeEvent, data, inspection::InspectionControl};
use iptv_store_sqlite::DatabaseKey;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::{Future, poll_fn},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Poll, Wake},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const KEY: [u8; 32] = [0x71; 32];
const TITLE: &str = "Synthetic Amber Live";
type GuideBarrier = (Arc<AtomicBool>, mpsc::Receiver<()>);
type Timers = Rc<RefCell<Vec<(Instant, futures_channel::oneshot::Sender<()>)>>>;

struct Server {
    address: String,
    stopped: Arc<AtomicBool>,
    guides: Arc<AtomicUsize>,
    fail_guides: Arc<AtomicBool>,
    new_guides: Arc<AtomicUsize>,
    barrier: Arc<Mutex<Option<GuideBarrier>>>,
    task: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn new(now: i64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let guides = Arc::new(AtomicUsize::new(0));
        let count = guides.clone();
        let fail_guides = Arc::new(AtomicBool::new(false));
        let failed = fail_guides.clone();
        let new_guides = Arc::new(AtomicUsize::new(0));
        let new_count = new_guides.clone();
        let barrier: Arc<Mutex<Option<GuideBarrier>>> = Arc::default();
        let held = barrier.clone();
        let xml = format!(
            "<tv><channel id='amber.main'><display-name>Synthetic Amber</display-name>\
             </channel><programme channel='amber.main' start='{}' stop='{}'>\
             <title>{TITLE}</title></programme></tv>",
            iptv_epg::format_xmltv_time(now - 60),
            iptv_epg::format_xmltv_time(now + 3600),
        );
        let task = thread::spawn(move || {
            for connection in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let mut stream = connection.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|p| p == b"\r\n\r\n") {
                    let n = stream.read(&mut buffer).unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..n]);
                }
                let body = if request.starts_with(b"GET /guide.xml ") {
                    count.fetch_add(1, Ordering::SeqCst);
                    if let Some((entered, release)) = held.lock().unwrap().take() {
                        entered.store(true, Ordering::SeqCst);
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                    xml.as_str()
                } else if request.starts_with(b"GET /new.xml ") {
                    new_count.fetch_add(1, Ordering::SeqCst);
                    xml.as_str()
                } else {
                    "#EXTM3U\n#EXTINF:-1 tvg-id=\"amber.main\",Synthetic Amber\n\
                     https://synthetic.invalid/amber.ts\n"
                };
                let status =
                    if request.starts_with(b"GET /guide.xml ") && failed.load(Ordering::SeqCst) {
                        "404 Synthetic unavailable"
                    } else {
                        "200 OK"
                    };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            address,
            stopped,
            guides,
            fail_guides,
            new_guides,
            barrier,
            task: Some(task),
        }
    }
    fn url(&self, path: &str) -> SecretUrl {
        SecretUrl::new(format!("http://{}{path}", self.address))
    }
    fn hold_next_guide(&self) -> (Arc<AtomicBool>, mpsc::Sender<()>) {
        let entered = Arc::new(AtomicBool::new(false));
        let (release, wait) = mpsc::channel();
        *self.barrier.lock().unwrap() = Some((entered.clone(), wait));
        (entered, release)
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(&self.address);
        self.task.take().unwrap().join().unwrap();
    }
}

struct Unpark(thread::Thread);
impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}
struct Host {
    owner: Rc<Runtime>,
    tasks: Rc<RefCell<VecDeque<LocalTask>>>,
    timers: Timers,
    _directory: tempfile::TempDir,
}
impl Host {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes(KEY))
        })));
        let tasks = Rc::new(RefCell::new(VecDeque::new()));
        let queued = tasks.clone();
        let timers = Rc::new(RefCell::new(Vec::new()));
        let delayed = timers.clone();
        owner.bind_tasks(
            move |task| queued.borrow_mut().push_back(task),
            move |duration| {
                let (done, wait) = futures_channel::oneshot::channel();
                delayed.borrow_mut().push((Instant::now() + duration, done));
                Box::pin(async move {
                    let _ = wait.await;
                })
            },
        );
        owner.start_services();
        Self {
            owner,
            tasks,
            timers,
            _directory: directory,
        }
    }
    fn drive<F: Future>(&self, future: F) -> F::Output {
        let waker = Arc::new(Unpark(thread::current())).into();
        let mut cx = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut timers = self.timers.borrow_mut();
            let mut index = 0;
            while index < timers.len() {
                if timers[index].0 <= Instant::now() {
                    let (_, ready) = timers.swap_remove(index);
                    let _ = ready.send(());
                } else {
                    index += 1;
                }
            }
            drop(timers);
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
            let count = self.tasks.borrow().len();
            for _ in 0..count {
                let Some(mut task) = self.tasks.borrow_mut().pop_front() else {
                    break;
                };
                if task.as_mut().poll(&mut cx).is_pending() {
                    self.tasks.borrow_mut().push_back(task);
                }
            }
            assert!(Instant::now() < deadline, "native fixture host timed out");
            thread::park_timeout(Duration::from_millis(2));
        }
    }
    fn until(&self, mut condition: impl FnMut() -> bool) {
        self.drive(poll_fn(|_| {
            if condition() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }));
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.owner.host_handle().hold_reports(false);
        self.owner.drain_services();
        self.tasks.borrow_mut().clear();
    }
}

#[test]
fn an_old_refresh_report_cannot_restore_programs_after_a_committed_repair() {
    repair_during_old_work(true);
}

#[test]
fn an_old_guide_download_cannot_republish_after_a_committed_repair() {
    repair_during_old_work(false);
}

fn repair_during_old_work(hold_report: bool) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let weak = Rc::downgrade(owner);
    let repaired = Rc::new(Cell::new(false));
    let after = repaired.clone();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let captured = seen.clone();
    owner.bind(move |event| {
        if let RuntimeEvent::ScheduleChanged { current, .. } = event {
            let owner = weak.upgrade().unwrap();
            assert!(Rc::ptr_eq(&owner.schedule(), &current));
            if current.channel_count() == 1 && after.get() {
                let minute = ((now - current.epoch_unix()) / 60) as i32;
                let program = current.program_at(0, minute);
                captured.borrow_mut().push(current.listing(0, program));
            }
        }
    });
    let (source, channel) = import_fixture(&host, &server, now);
    let source_id = channel.source;
    let handle = owner.host_handle();
    let download = (!hold_report).then(|| server.hold_next_guide());
    handle.hold_reports(hold_report);
    data::start_import(
        owner,
        data::Job {
            source,
            epg_url: None,
            stored: Some(source_id),
            purpose: data::Purpose::Refresh,
            edit: false,
        },
        |_| {},
    );
    host.until(|| match &download {
        Some((entered, _)) => entered.load(Ordering::SeqCst),
        None => handle.reports_waiting() == 1,
    });
    let old = owner.pending_import_completion(source_id).unwrap();
    let window = TimeWindow {
        from: now - 60,
        to: now + 3600,
    };
    let plan = host
        .drive(owner.preview_guide_repair(
            Request::mapping(channel.clone(), Target::NoGuide, window),
            InspectionControl::default(),
        ))
        .unwrap();
    let outcome = host
        .drive(owner.apply_guide_repair(plan.id, plan.digest, InspectionControl::default()))
        .unwrap();
    assert!(outcome.mapping_saved);
    let committed = host
        .drive(owner.guide_repair_operation(outcome.operation.clone()))
        .unwrap();
    // Drain publication while the old worker remains blocked at its real report barrier.
    host.until(|| {
        host.drive(owner.guide_repair_operation(committed.id.clone()))
            .unwrap()
            .effective
            == Effective::Installed
    });
    if hold_report {
        assert_eq!(handle.reports_waiting(), 1);
    }
    repaired.set(true);
    let requests = server.guides.load(Ordering::SeqCst);
    handle.hold_reports(false);
    if let Some((_, release)) = download {
        let _ = release.send(());
    }
    host.drive(old);
    assert_eq!(
        server.guides.load(Ordering::SeqCst),
        requests,
        "the superseded post-playlist guide phase must not download again"
    );
    let current = host
        .drive(owner.inspect_channel(channel.clone(), InspectionControl::default()))
        .unwrap();
    assert_eq!(current.choice, Choice::NoGuide);
    let programs = host
        .drive(owner.query_programs(
            Query::source(source_id),
            window,
            Some(channel),
            InspectionControl::default(),
        ))
        .unwrap();
    assert!(programs.items.is_empty());
    if hold_report {
        assert!(
            !seen.borrow().is_empty(),
            "old catalog report was actually presented"
        );
    }
    let schedule = owner.schedule();
    let minute = ((now - schedule.epoch_unix()) / 60) as i32;
    assert_ne!(
        schedule.listing(0, schedule.program_at(0, minute)),
        Some(Listing::Title(TITLE.into()))
    );
    assert!(
        seen.borrow()
            .iter()
            .all(|listing| listing != &Some(Listing::Title(TITLE.into()))),
        "the old in-memory schedule bypassed the newer stored mapping"
    );
}

fn import_fixture(host: &Host, server: &Server, now: i64) -> (Source, ChannelRef) {
    let owner = &host.owner;
    let source = Source {
        name: "Synthetic repair fence".into(),
        config: SourceConfig::M3u(M3uSourceConfig {
            location: server.url("/playlist.m3u"),
            user_agent: None,
            referrer: None,
            origin: None,
        }),
    };
    data::start_import(
        owner,
        data::Job {
            source: source.clone(),
            epg_url: Some(data::ImportGuide::Required(server.url("/guide.xml"))),
            stored: None,
            purpose: data::Purpose::Add,
            edit: false,
        },
        |_| {},
    );
    host.until(|| {
        let schedule = owner.schedule();
        if schedule.channel_count() != 1 {
            return false;
        }
        let minute = ((now - schedule.epoch_unix()) / 60) as i32;
        schedule.listing(0, schedule.program_at(0, minute)) == Some(Listing::Title(TITLE.into()))
    });
    let source_id = owner.shown_source().unwrap();
    if let Some(initial) = owner.pending_import_completion(source_id) {
        host.drive(initial);
    }
    let before = host
        .drive(owner.query_channels(Query::source(source_id), InspectionControl::default()))
        .unwrap();
    let channel: ChannelRef = before.items[0].key.clone();
    (source, channel)
}

#[test]
fn a_canceled_guide_update_cannot_report_success_after_guide_deletion() {
    canceled_update_after_deletion(false);
}

#[test]
fn a_guide_update_revoked_before_dispatch_cannot_report_the_workers_are_busy() {
    canceled_update_after_deletion(true);
}

fn canceled_update_after_deletion(before_dispatch: bool) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let source = channel.source;
    data::refresh_guide_status(owner);
    host.until(|| !owner.source_lines(source).is_empty());

    let notices = Rc::new(RefCell::new(Vec::new()));
    let observed = notices.clone();
    owner.bind(move |event| {
        if let RuntimeEvent::Notify(message) = event {
            observed.borrow_mut().push(message);
        }
    });
    let download = (!before_dispatch).then(|| server.hold_next_guide());
    let result = Rc::new(Cell::new(None));
    let completed = result.clone();
    assert!(data::update_source_guide(owner, source, move |success| {
        completed.set(Some(success));
    }));
    // Poll the update separately so its completion can arrive after Clear's.
    let mut update = host.tasks.borrow_mut().pop_back().unwrap();
    if let Some((entered, _)) = &download {
        host.drive(poll_fn(|cx| {
            assert!(update.as_mut().poll(cx).is_pending());
            if entered.load(Ordering::SeqCst) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }));
    }
    let deleted = Rc::new(Cell::new(None));
    let cleared = deleted.clone();
    assert!(data::clear_source_guide(owner, source, move |success| {
        cleared.set(Some(success));
    }));
    host.until(|| deleted.get().is_some());
    assert_eq!(deleted.get(), Some(true));
    assert_eq!(result.get(), None, "the canceled update is still unwinding");

    if before_dispatch {
        owner.host_handle().refuse_work(1);
    }
    host.drive(update);
    assert_eq!(
        result.get(),
        Some(false),
        "a revoked update must not replace the deletion confirmation with success"
    );
    assert!(notices.borrow().is_empty(), "no stale admission notice");
    assert!(!owner.is_updating(source), "the update is no longer busy");
    assert!(
        owner.host_handle().guide_check_registered(source),
        "revoked work leaves a guide check"
    );
}

#[test]
fn an_unbound_runtime_updates_its_catalog_organization_and_favorites() {
    use iptv_core::organization::GroupPreference;
    use iptv_guide::combined::{epg_channel, qualified_key};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let source = channel.source;
    let before = owner.schedule();
    let key = before.channel_key(0).unwrap();
    owner.toggle_favorite(0);
    owner.record_played(&key);
    assert_eq!(owner.favorite_channels(), [0]);
    assert_eq!(owner.recent_channels(), [0]);

    host.drive(iptv_runtime::commands::set_group_preference(
        owner,
        source,
        "__other__".into(),
        GroupPreference::EpgOffsetMinutes(15),
    ))
    .unwrap();
    data::organization_changed(owner, source);
    let offset = |row| {
        let schedule = owner.schedule();
        epg_channel(&*schedule, row).map(|(epg, local)| epg.epg_offset_minutes(local))
    };
    host.until(|| offset(0) == Some(15));
    assert!(!Rc::ptr_eq(&owner.schedule(), &before));
    assert_eq!(owner.favorites_channel_of(&key), Some(0));
    assert_eq!(owner.favorite_channels(), [0]);
    assert_eq!(owner.recent_channels(), [0]);

    // Adding a second playlist takes the already prepared single-source
    // schedule into combined mode. Its edit and key-based lists carry over.
    data::start_import(
        owner,
        data::Job {
            source: Source {
                name: "Synthetic second catalog".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: server.url("/second.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            },
            epg_url: None,
            stored: None,
            purpose: data::Purpose::Add,
            edit: false,
        },
        |_| {},
    );
    host.until(|| data::combined::active(owner) && owner.schedule().channel_count() == 2);
    let combined_key = qualified_key(source.0, &key);
    let row = owner.schedule().find_channel(&combined_key).unwrap();
    assert_eq!(offset(row), Some(15));
    assert_eq!(owner.favorites_channel_of(&combined_key), Some(row));
    assert_eq!(owner.favorite_channels(), [row]);
    assert_eq!(owner.recent_channels(), [row]);
}

#[test]
fn last_single_source_deletion_installs_an_empty_guide_without_a_subscriber() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let key = owner.schedule().channel_key(0).unwrap();
    owner.toggle_favorite(0);
    owner.record_played(&key);
    host.drive(owner.flush_favorites());

    host.drive(data::delete(owner, channel.source)).unwrap();
    assert!(owner.shown_source().is_none());
    assert_eq!(owner.schedule().channel_count(), 0);
    assert!(owner.favorites_channel_of(&key).is_none());
    assert!(owner.favorite_channels().is_empty());
    assert!(owner.recent_channels().is_empty());
}

#[test]
fn a_failed_postcommit_refresh_recovers_without_repeating_the_saved_mutation() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let source = channel.source;
    let initial = TimeWindow {
        from: now - 60,
        to: now + 3600,
    };
    let programs = host
        .drive(owner.query_programs(
            Query::source(source),
            initial,
            Some(channel.clone()),
            InspectionControl::default(),
        ))
        .unwrap();
    let feed = programs.items[0].candidate.feed;
    let shifted = TimeWindow {
        from: now + 3540,
        to: now + 7200,
    };
    let mut request = Request::mapping(channel, Target::Automatic, shifted);
    request.feeds.push(FeedEdit {
        feed,
        enabled: None,
        shift_minutes: Some(60),
        remove: false,
    });
    let plan = host
        .drive(owner.preview_guide_repair(request, InspectionControl::default()))
        .unwrap();
    server.fail_guides.store(true, Ordering::SeqCst);
    let saved = host
        .drive(owner.apply_guide_repair(plan.id, plan.digest, InspectionControl::default()))
        .unwrap();
    assert!(saved.mapping_saved && saved.configuration_committed);
    assert_eq!(saved.effective, Effective::Pending);
    host.until(|| {
        let operation = host
            .drive(owner.guide_repair_operation(saved.operation.clone()))
            .unwrap();
        operation.phase == OperationPhase::Failed && server.guides.load(Ordering::SeqCst) >= 2
    });
    let failed_operation = host
        .drive(owner.guide_repair_operation(saved.operation.clone()))
        .unwrap();
    assert_eq!(failed_operation.effective, Effective::Failed);
    let failed = host
        .drive(owner.verify_guide_repair(
            saved.operation.clone(),
            shifted,
            InspectionControl::default(),
        ))
        .unwrap();
    assert!(
        failed.current_revision,
        "the saved mutation survives download failure"
    );
    assert!(!failed.configuration_effective && !failed.verified_coverage);
    server.fail_guides.store(false, Ordering::SeqCst);
    data::refresh_guide_status(owner);
    host.until(|| !owner.source_lines(source).is_empty());
    let done = Rc::new(Cell::new(false));
    let completed = done.clone();
    assert!(data::update_source_guide(owner, source, move |accepted| {
        assert!(accepted);
        completed.set(true);
    }));
    host.until(|| done.get());
    let recovered = host
        .drive(owner.verify_guide_repair(
            saved.operation.clone(),
            shifted,
            InspectionControl::default(),
        ))
        .unwrap();
    assert!(
        recovered.current_revision
            && recovered.configuration_effective
            && recovered.verified_coverage
    );
    assert_eq!(recovered.programs_available, 1);
    let recovered_operation = host
        .drive(owner.guide_repair_operation(saved.operation.clone()))
        .unwrap();
    assert_eq!(recovered_operation.effective, Effective::Installed);
    assert_eq!(recovered_operation.phase, OperationPhase::Verified);
    let history = host
        .drive(owner.recent_guide_repairs(source, 10, InspectionControl::default()))
        .unwrap();
    assert_eq!(
        history.len(),
        1,
        "recovery refresh must not create another saved repair"
    );
    assert_eq!(history[0].id, saved.commit.id);
}

/// Store boundary holds are process-wide. Other runtime tests may use the
/// same writer and reader phases while Cargo runs this module in parallel.
fn run_with_boundary_holds(test: &str, run: impl FnOnce()) {
    const CHILD: &str = "IPTV_FOUNDATION_FENCE_SCENARIO";
    let name = format!("foundation_repair_fences::{test}");
    if std::env::var(CHILD).as_deref() == Ok(name.as_str()) {
        run();
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--nocapture"])
        .env(CHILD, &name)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{name} failed: {}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn playlist_visibility_is_applied_across_consecutive_save_sequences() {
    run_with_boundary_holds(
        "playlist_visibility_is_applied_across_consecutive_save_sequences",
        || {
            use iptv_runtime::boundary_delay::hold_next;

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let id = channel.source;

            let metadata = hold_next("store_results", "read");
            let hide = data::toggle_playlist_visibility(owner, id);
            host.until(|| metadata.is_entered());
            let availability = hold_next("store_results", "read");
            metadata.release();
            host.until(|| availability.is_entered());

            let show_write = hold_next("store_results", "write");
            let show = data::toggle_playlist_visibility(owner, id);
            availability.release();
            host.until(|| show_write.is_entered());
            let hide_again = data::toggle_playlist_visibility(owner, id);
            show_write.release();
            host.drive(hide).unwrap();
            host.drive(show).unwrap();
            host.drive(hide_again).unwrap();

            assert!(!data::playlists(owner).unwrap()[0].policy.enabled);
            assert_eq!(owner.shown_source(), None);
            assert_eq!(owner.schedule().channel_count(), 0);
        },
    );
}

#[test]
fn disabling_a_reenabled_playlist_while_it_opens_leaves_the_guide_empty() {
    run_with_boundary_holds(
        "disabling_a_reenabled_playlist_while_it_opens_leaves_the_guide_empty",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let source = channel.source;
            host.drive(data::hide_playlist(owner, source)).unwrap();
            assert_eq!(owner.schedule().channel_count(), 0);

            let opening = iptv_runtime::boundary_delay::hold_next(
                "stored_opening_source",
                &source.0.to_string(),
            );
            host.drive(data::toggle_playlist_visibility(owner, source))
                .unwrap();
            host.until(|| opening.is_entered());
            let finished = owner.pending_import_completion(source).unwrap();
            host.drive(data::hide_playlist(owner, source)).unwrap();
            opening.release();
            host.drive(finished);

            assert_eq!(owner.shown_source(), None);
            assert_eq!(owner.schedule().channel_count(), 0);
        },
    );
}

#[test]
fn a_failed_visibility_save_keeps_the_last_saved_choice_in_the_guide() {
    run_with_boundary_holds(
        "a_failed_visibility_save_keeps_the_last_saved_choice_in_the_guide",
        || {
            use iptv_core::parental::Pin;
            use iptv_runtime::boundary_delay::hold_next;
            use iptv_settings::{Value, keys};

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let id = channel.source;
            host.drive(owner.parental_change_pin(None, Pin::parse("2468").unwrap()))
                .unwrap();
            host.drive(owner.set_setting_and_wait(
                keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                Value::choice("blocked_content_and_settings"),
            ))
            .unwrap();
            assert!(owner.parental_settings_allowed());

            let metadata = hold_next("store_results", "read");
            let hide = data::toggle_playlist_visibility(owner, id);
            host.until(|| metadata.is_entered());
            let availability = hold_next("store_results", "read");
            metadata.release();
            host.until(|| availability.is_entered());

            let show = data::toggle_playlist_visibility(owner, id);
            owner.parental_lock();
            availability.release();
            let (hide, show) = host.drive(async { (hide.await, show.await) });
            assert_eq!(hide, Ok(data::PlaylistVisibilityOutcome::Saved));
            assert_eq!(show, Err(data::PlaylistVisibilityError::SettingsLocked));
            assert!(!data::playlists(owner).unwrap()[0].policy.enabled);
            assert_eq!(owner.shown_source(), None);
            assert_eq!(owner.schedule().channel_count(), 0);
        },
    );
}

#[test]
fn a_reused_playlist_id_cannot_receive_queued_rename_or_delete() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let id = channel.source;
    let expected = owner.playlist_incarnation(id).unwrap();
    let writer = owner.host_handle().hold_writer().unwrap();
    assert!(writer.wait_entered(Duration::from_secs(5)));
    let mut rename = std::pin::pin!(data::rename(owner, id, "Generated stale name"));
    host.drive(poll_fn(|cx| {
        assert!(rename.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    }));
    let mut store = iptv_store_sqlite::Store::open_encrypted(
        host._directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
    )
    .unwrap();
    assert!(store.delete_source(id).unwrap());
    let replacement = crate::common::m3u_source("Generated replacement");
    assert_eq!(store.add_source(&replacement).unwrap(), id);
    assert_ne!(store.source_incarnation(id).unwrap(), expected);
    writer.release();
    assert!(host.drive(rename).is_err());
    // The displayed snapshot still refers to the deleted source.
    assert_eq!(owner.playlist_incarnation(id), Some(expected.clone()));
    assert!(host.drive(data::delete(owner, id)).is_err());
    assert!(
        host.drive(data::update_policy(owner, id, |policy| policy.enabled = false))
            .is_err()
    );
    assert!(store.source_policy(id).unwrap().enabled);
    let original = owner.source_details(id).unwrap();
    assert_stale_edit_canceled(&host, id, original.clone());
    assert_eq!(store.source(id).unwrap().unwrap().source, replacement);
    data::refresh_guide_status(owner);
    host.until(|| {
        owner
            .playlist_incarnation(id)
            .is_some_and(|current| current != expected)
    });
    assert_eq!(owner.source_details(id).unwrap(), replacement);
    data::try_details_if_current(owner, id, &expected, original);
    assert!(owner.pending_import_completion(id).is_none());
    host.drive(data::rename(owner, id, "Generated fresh name"))
        .unwrap();
    assert_eq!(
        store.source(id).unwrap().unwrap().source.name,
        "Generated fresh name"
    );
}

#[test]
fn a_reused_playlist_id_cannot_receive_queued_guide_edits_clear_or_choice() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let id = channel.source;
    let expected = owner.playlist_incarnation(id).unwrap();

    let writer = owner.host_handle().hold_writer().unwrap();
    assert!(writer.wait_entered(Duration::from_secs(15)));

    let edit_op = data::guides::Edit::Add {
        url: server.url("/stale-guide.xml"),
        name: Some("Generated stale feed".into()),
    };
    let mut edit = std::pin::pin!(data::edit_guides(owner, id, &edit_op));
    host.drive(poll_fn(|cx| {
        assert!(edit.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    }));

    let clear_done = Rc::new(Cell::new(None));
    let clear_reply = clear_done.clone();
    assert!(data::clear_source_guide(owner, id, move |ok| {
        clear_reply.set(Some(ok));
    }));

    let assign_done = Rc::new(Cell::new(None));
    let assign_reply = assign_done.clone();
    data::assign::choose(
        owner,
        id,
        channel.content.as_str().to_owned(),
        data::assign::Choice::NoGuide,
        move |applied| {
            assign_reply.set(Some(applied));
        },
    );

    let mut store = iptv_store_sqlite::Store::open_encrypted(
        host._directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
    )
    .unwrap();
    assert!(store.delete_source(id).unwrap());
    let replacement = crate::common::m3u_source("Generated guide replacement");
    assert_eq!(store.add_source(&replacement).unwrap(), id);
    assert_ne!(store.source_incarnation(id).unwrap(), expected);
    // Record EPG state for the replacement so a stale clear would delete it.
    store
        .record_epg_failure(id, iptv_store_sqlite::ImportErrorKind::Network)
        .unwrap();
    assert!(store.guide_sources(id).unwrap().is_empty());
    assert!(store.epg_overrides(id).unwrap().is_empty());
    assert!(store.epg_guide(id).unwrap().is_some());

    writer.release();
    assert!(host.drive(edit).is_err());
    host.until(|| clear_done.get().is_some() && assign_done.get().is_some());
    assert_eq!(clear_done.get(), Some(false));
    assert_eq!(assign_done.get(), Some(data::assign::Applied::Failed));

    assert!(
        store.guide_sources(id).unwrap().is_empty(),
        "stale feed edit mutated replacement playlist"
    );
    assert!(
        store.epg_overrides(id).unwrap().is_empty(),
        "stale channel guide choice mutated replacement playlist"
    );
    assert!(
        store.epg_guide(id).unwrap().is_some(),
        "stale guide clear wiped replacement playlist EPG"
    );

    // Reload the snapshot to the replacement playlist, start a refresh on it,
    // and confirm stale-incarnation clear/choice calls do not cancel that work.
    data::refresh_guide_status(owner);
    host.until(|| {
        owner
            .playlist_incarnation(id)
            .is_some_and(|current| current != expected)
    });
    let (requested, respond) = server.hold_next_guide();
    let replacement_feed = data::guides::Edit::Add {
        url: server.url("/guide.xml"),
        name: Some("Generated replacement feed".into()),
    };
    assert!(
        host.drive(data::edit_guides(owner, id, &replacement_feed))
            .unwrap()
    );
    let update_done = Rc::new(Cell::new(None));
    let update_reply = update_done.clone();
    assert!(data::update_source_guide(owner, id, move |ok| {
        update_reply.set(Some(ok));
    }));
    host.until(|| requested.load(Ordering::Acquire));
    assert!(
        owner.pending_import_completion(id).is_some(),
        "replacement guide update must be tracked"
    );

    let stale_clear = Rc::new(Cell::new(None));
    let stale_clear_reply = stale_clear.clone();
    assert!(data::clear_source_guide_if_current(
        owner,
        id,
        &expected,
        move |ok| stale_clear_reply.set(Some(ok)),
    ));
    let stale_choice = Rc::new(Cell::new(None));
    let stale_choice_reply = stale_choice.clone();
    data::assign::choose_if_current(
        owner,
        id,
        &expected,
        channel.content.as_str().to_owned(),
        data::assign::Choice::NoGuide,
        move |applied| stale_choice_reply.set(Some(applied)),
    );
    host.until(|| stale_clear.get().is_some() && stale_choice.get().is_some());
    assert_eq!(stale_clear.get(), Some(false));
    assert_eq!(stale_choice.get(), Some(data::assign::Applied::Failed));
    assert!(
        owner.pending_import_completion(id).is_some(),
        "stale guide action canceled the replacement playlist's active guide update"
    );
    let _ = respond.send(());
    host.until(|| update_done.get().is_some());
    assert_eq!(update_done.get(), Some(true));
}

fn assert_stale_edit_canceled(host: &Host, id: iptv_library::SourceId, original: Source) {
    let owner = &host.owner;
    let result = Rc::new(Cell::new(None));
    let reply = result.clone();
    data::start_import(
        owner,
        data::Job {
            source: original,
            stored: Some(id),
            purpose: data::Purpose::Background,
            edit: true,
            epg_url: None,
        },
        move |update| {
            if let data::Update::Done(done) = update {
                reply.set(Some(done.unwrap_err().kind));
            }
        },
    );
    host.until(|| result.get().is_some());
    assert_eq!(
        result.get(),
        Some(iptv_core::add_playlist::FailureKind::Canceled)
    );
}

#[test]
fn a_missing_snapshot_row_cannot_adopt_a_replacement_from_disk() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (original, channel) = import_fixture(&host, &server, now);
    let id = channel.source;
    host.drive(data::delete(owner, id)).unwrap();
    assert!(data::playlists(owner).unwrap().is_empty());
    let mut store = iptv_store_sqlite::Store::open_encrypted(
        host._directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
    )
    .unwrap();
    let replacement = crate::common::m3u_source("Generated replacement");
    assert_eq!(store.add_source(&replacement).unwrap(), id);
    assert!(host.drive(data::rename(owner, id, "Stale name")).is_err());
    assert!(
        host.drive(data::update_policy(owner, id, |policy| policy.enabled = false))
            .is_err()
    );
    assert!(host.drive(data::delete(owner, id)).is_err());
    assert_stale_edit_canceled(&host, id, original);
    assert_eq!(store.source(id).unwrap().unwrap().source, replacement);
    assert!(store.source_policy(id).unwrap().enabled);
}

#[test]
fn a_committed_delete_detaches_the_old_catalog_without_forgetting_a_reused_id() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let id = channel.source;
    let include_vod = move |runtime: &iptv_runtime::Runtime| {
        runtime.settings().bool(
            iptv_settings::keys::PLAYLISTS_INCLUDE_VOD,
            &iptv_settings::Target::playlist(id.0.to_string()),
        )
    };
    assert!(include_vod(owner));
    owner
        .set_playlist_setting(
            id,
            "playlists.include_vod",
            iptv_settings::Value::Bool(false),
        )
        .unwrap();
    assert!(!include_vod(owner));
    let replacement = crate::common::m3u_source("Generated replacement");
    let store = RefCell::new(
        iptv_store_sqlite::Store::open_encrypted(
            host._directory.path().join("iptv.sqlite"),
            &DatabaseKey::from_bytes(KEY),
        )
        .unwrap(),
    );
    let weak = Rc::downgrade(owner);
    let inserted = Cell::new(false);
    let source = replacement.clone();
    owner.bind(move |event| match event {
        // The patch notifies observers after commit but before the next read.
        RuntimeEvent::LibraryChanged
            if weak.upgrade().unwrap().playlist_incarnation(id).is_none()
                && !inserted.replace(true) =>
        {
            let owner = weak.upgrade().unwrap();
            assert!(include_vod(&owner));
            let mut store = store.borrow_mut();
            assert_eq!(store.add_source(&source).unwrap(), id);
            owner
                .set_playlist_setting(
                    id,
                    "playlists.include_vod",
                    iptv_settings::Value::Bool(false),
                )
                .unwrap();
            store
                .set_source_policy(
                    id,
                    iptv_library::SourcePolicy {
                        enabled: false,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        RuntimeEvent::ForgetSource(source) if source == id => panic!("forgot replacement"),
        _ => {}
    });
    host.drive(data::delete(owner, id)).unwrap();
    assert_eq!(owner.source_details(id).unwrap(), replacement);
    assert!(!include_vod(owner));
    assert_eq!(owner.shown_source(), None);
    assert_eq!(owner.schedule().channel_count(), 0);
}

#[test]
fn a_queued_visibility_save_cannot_change_a_replacement_playlist() {
    run_with_boundary_holds(
        "a_queued_visibility_save_cannot_change_a_replacement_playlist",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let id = channel.source;

            let held = iptv_runtime::boundary_delay::hold_next("store_results", "write");
            let hide = data::toggle_playlist_visibility(owner, id);
            host.until(|| held.is_entered());
            let show = data::toggle_playlist_visibility(owner, id);
            // The hold delays the visibility reply. Pause the writer too so
            // the fixture can replace the saved source on a separate connection.
            let writer = owner.host_handle().hold_writer().unwrap();
            assert!(writer.wait_entered(Duration::from_secs(5)));
            let mut store = iptv_store_sqlite::Store::open_encrypted(
                host._directory.path().join("iptv.sqlite"),
                &DatabaseKey::from_bytes(KEY),
            )
            .unwrap();
            assert!(!store.source_policy(id).unwrap().enabled);
            assert!(store.delete_source(id).unwrap());
            let replacement = store
                .add_source(&crate::common::m3u_source("Generated replacement"))
                .unwrap();
            assert_eq!(replacement, id);
            store
                .set_source_policy(
                    id,
                    iptv_library::SourcePolicy {
                        enabled: false,
                        ..Default::default()
                    },
                )
                .unwrap();

            writer.release();
            held.release();
            let (hide, show) = host.drive(async { (hide.await, show.await) });
            assert_eq!(hide, Ok(data::PlaylistVisibilityOutcome::Saved));
            assert_eq!(show, Err(data::PlaylistVisibilityError::SaveFailed));
            assert!(!store.source_policy(id).unwrap().enabled);
        },
    );
}

#[test]
fn dropping_a_visibility_task_clears_intent_and_releases_its_callers() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let id = channel.source;

    let first = data::hide_playlist(owner, id);
    let task = host.tasks.borrow_mut().pop_back().unwrap();
    let joined = data::hide_playlist(owner, id);
    assert!(!data::playlist_visibility_rows(owner)[0].policy.enabled);
    drop(task);
    let failed = Err(data::PlaylistVisibilityError::SaveFailed);
    assert_eq!(host.drive(first), failed);
    assert_eq!(host.drive(joined), failed);
    assert!(data::playlist_visibility_rows(owner)[0].policy.enabled);

    let hide = data::hide_playlist(owner, id);
    let show = data::toggle_playlist_visibility(owner, id);
    let (hide, show) = host.drive(async { (hide.await, show.await) });
    assert_eq!(hide, Ok(data::PlaylistVisibilityOutcome::Superseded));
    assert_eq!(show, Ok(data::PlaylistVisibilityOutcome::Saved));

    assert!(host.drive(data::hide_playlist(owner, id)).is_ok());
    assert!(!data::playlists(owner).unwrap()[0].policy.enabled);
}

#[test]
fn an_authorized_hide_survives_an_older_denied_hide_reply() {
    run_with_boundary_holds(
        "an_authorized_hide_survives_an_older_denied_hide_reply",
        || {
            use iptv_core::parental::{Pin, Target};
            use iptv_runtime::boundary_delay::hold_next;
            use iptv_settings::{Value, keys};

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let id = channel.source;
            let pin = Pin::parse("2468").unwrap();
            host.drive(owner.parental_change_pin(None, pin.clone()))
                .unwrap();
            host.drive(owner.set_setting_and_wait(
                keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                Value::choice("blocked_content_and_settings"),
            ))
            .unwrap();
            assert!(owner.parental_settings_allowed());

            let denied = hold_next("store_results", "write");
            let first = data::hide_playlist(owner, id);
            owner.parental_lock();
            host.until(|| denied.is_entered());
            let grant = host.drive(owner.parental_verify_pin(Target::settings(), pin));
            owner.parental_grant(grant.unwrap()).unwrap();
            let newer = data::hide_playlist(owner, id);
            assert!(!data::playlist_visibility_rows(owner)[0].policy.enabled);
            denied.release();

            let (older, newer) = host.drive(async { (first.await, newer.await) });
            assert_eq!(older, Err(data::PlaylistVisibilityError::SettingsLocked));
            assert_eq!(newer, Ok(data::PlaylistVisibilityOutcome::Saved));
            assert!(!data::playlists(owner).unwrap()[0].policy.enabled);
            assert_eq!(owner.schedule().channel_count(), 0);
        },
    );
}

#[test]
fn a_queued_visibility_change_cannot_use_a_later_parental_grant() {
    use iptv_core::parental::{Pin, Target};
    use iptv_settings::{Value, keys};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let id = channel.source;
    let pin = Pin::parse("2468").unwrap();
    host.drive(owner.parental_change_pin(None, pin.clone()))
        .unwrap();
    host.drive(owner.set_setting_and_wait(
        keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
        Value::choice("blocked_content_and_settings"),
    ))
    .unwrap();
    assert!(owner.parental_settings_allowed());

    let pending = data::hide_playlist(owner, id);
    let task = host.tasks.borrow_mut().pop_back().unwrap();
    owner.parental_lock();
    let grant = host.drive(owner.parental_verify_pin(Target::settings(), pin));
    owner.parental_grant(grant.unwrap()).unwrap();
    host.tasks.borrow_mut().push_back(task);
    assert_eq!(
        host.drive(pending),
        Err(data::PlaylistVisibilityError::SettingsLocked)
    );
    assert!(data::playlists(owner).unwrap()[0].policy.enabled);
    assert_eq!(owner.shown_source(), Some(id));

    assert_eq!(
        host.drive(data::hide_playlist(owner, id)),
        Ok(data::PlaylistVisibilityOutcome::Saved)
    );
    assert!(!data::playlists(owner).unwrap()[0].policy.enabled);
}

#[test]
fn restoring_visibility_loads_the_playlist_missing_from_the_combined_guide() {
    run_with_boundary_holds(
        "restoring_visibility_loads_the_playlist_missing_from_the_combined_guide",
        || {
            use iptv_runtime::boundary_delay::hold_next;

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (source, channel) = import_fixture(&host, &server, now);
            let id = channel.source;
            add_visibility_fixture_playlists(&host, &source);

            let metadata = hold_next("store_results", "read");
            let hide = data::hide_playlist(owner, id);
            host.until(|| metadata.is_entered());
            let availability = hold_next("store_results", "read");
            metadata.release();
            host.until(|| availability.is_entered());

            data::switch_all(owner);
            host.until(|| owner.shown_source().is_none() && owner.schedule().channel_count() == 2);
            let show = data::toggle_playlist_visibility(owner, id);
            availability.release();
            host.drive(async {
                hide.await.unwrap();
                show.await.unwrap();
            });
            wait_for_visibility_part(&host, id);
        },
    );
}

#[test]
fn restoring_visibility_reads_saved_channels_during_a_failing_refresh() {
    run_with_boundary_holds(
        "restoring_visibility_reads_saved_channels_during_a_failing_refresh",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (mut source, channel) = import_fixture(&host, &server, now);
            let id = channel.source;
            add_visibility_fixture_playlists(&host, &source);

            host.drive(data::hide_playlist(owner, id)).unwrap();
            data::switch_all(owner);
            host.until(|| owner.shown_source().is_none() && owner.schedule().channel_count() == 2);

            // Try alternate details on the hidden source. This endpoint is held
            // and then fails without changing the saved playlist or channels.
            let SourceConfig::M3u(config) = &mut source.config else {
                panic!("expected the M3U fixture");
            };
            config.location = server.url("/guide.xml");
            let (request_entered, release_request) = server.hold_next_guide();
            let refresh_failed = Rc::new(Cell::new(false));
            let failed = refresh_failed.clone();
            data::start_import(
                owner,
                data::Job {
                    source,
                    epg_url: None,
                    stored: Some(id),
                    purpose: data::Purpose::Background,
                    edit: true,
                },
                move |update| {
                    if matches!(update, data::Update::Done(Err(_))) {
                        failed.set(true);
                    }
                },
            );
            host.until(|| request_entered.load(Ordering::SeqCst));
            let refresh = owner.pending_import_completion(id).unwrap();

            host.drive(data::toggle_playlist_visibility(owner, id))
                .unwrap();
            server.fail_guides.store(true, Ordering::SeqCst);
            release_request.send(()).unwrap();
            host.drive(refresh);
            assert!(refresh_failed.get());
            wait_for_visibility_part(&host, id);
        },
    );
}

#[test]
fn restoring_visibility_reopens_a_catalog_discarded_while_hidden() {
    run_with_boundary_holds(
        "restoring_visibility_reopens_a_catalog_discarded_while_hidden",
        || {
            use iptv_runtime::boundary_delay::hold_next;

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (source, channel) = import_fixture(&host, &server, now);
            let id = channel.source;
            add_visibility_fixture_playlists(&host, &source);

            let metadata = hold_next("store_results", "read");
            let hide = data::hide_playlist(owner, id);
            host.until(|| metadata.is_entered());
            let availability = hold_next("store_results", "read");
            metadata.release();
            host.until(|| availability.is_entered());

            data::switch_all(owner);
            host.until(|| owner.shown_source().is_none() && owner.schedule().channel_count() == 2);
            let catalog_reported = Rc::new(Cell::new(false));
            let reported = catalog_reported.clone();
            let (guide_entered, release_guide) = server.hold_next_guide();
            data::start_import(
                owner,
                data::Job {
                    source,
                    epg_url: None,
                    stored: Some(id),
                    purpose: data::Purpose::Background,
                    edit: false,
                },
                move |update| {
                    if matches!(update, data::Update::Done(Ok(_))) {
                        reported.set(true);
                    }
                },
            );
            host.until(|| catalog_reported.get() && guide_entered.load(Ordering::SeqCst));
            assert_eq!(owner.schedule().channel_count(), 2);
            let old = owner.pending_import_completion(id).unwrap();

            let show = data::toggle_playlist_visibility(owner, id);
            availability.release();
            host.drive(async {
                hide.await.unwrap();
                show.await.unwrap();
            });
            server.fail_guides.store(true, Ordering::SeqCst);
            release_guide.send(()).unwrap();
            host.drive(old);
            wait_for_visibility_part(&host, id);
        },
    );
}

fn wait_for_visibility_part(host: &Host, id: iptv_library::SourceId) {
    let owner = &host.owner;
    if owner.schedule().channel_count() != 3 {
        let loaded = owner
            .pending_import_completion(id)
            .expect("the newly eligible playlist needs a combined catalog");
        host.drive(loaded);
    }
    assert_eq!(owner.schedule().channel_count(), 3);
}

fn add_visibility_fixture_playlists(host: &Host, source: &Source) {
    let owner = &host.owner;
    let writer = owner.host_handle().hold_writer().unwrap();
    assert!(writer.wait_entered(Duration::from_secs(5)));
    {
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            host._directory.path().join("iptv.sqlite"),
            &DatabaseKey::from_bytes(KEY),
        )
        .unwrap();
        for name in ["Generated first choice", "Generated second choice"] {
            let mut extra = source.clone();
            extra.name = name.into();
            store.add_source(&extra).unwrap();
        }
    }
    writer.release();
    data::refresh_guide_status(owner);
    host.until(|| data::playlists(owner).is_ok_and(|rows| rows.len() == 3));
}

#[test]
fn manual_guide_update_survives_a_held_edit_reload() {
    run_with_boundary_holds("manual_guide_update_survives_a_held_edit_reload", || {
        update_during_guide_edit("read");
    });
}

#[test]
fn manual_guide_update_survives_a_held_edit_write_reply() {
    run_with_boundary_holds(
        "manual_guide_update_survives_a_held_edit_write_reply",
        || {
            update_during_guide_edit("write");
        },
    );
}

#[test]
fn an_unchanged_feed_edit_keeps_the_active_manual_guide_update() {
    run_with_boundary_holds(
        "an_unchanged_feed_edit_keeps_the_active_manual_guide_update",
        || repeat_update_during_held_feed_edit(false),
    );
}

#[test]
fn a_changed_feed_edit_restarts_the_repeated_manual_guide_update() {
    run_with_boundary_holds(
        "a_changed_feed_edit_restarts_the_repeated_manual_guide_update",
        || repeat_update_during_held_feed_edit(true),
    );
}

fn repeat_update_during_held_feed_edit(changed: bool) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let source = channel.source;
    data::refresh_guide_status(owner);
    host.until(|| !owner.source_lines(source).is_empty());
    let feed = &owner.source_lines(source)[0].source;
    let change = if changed {
        data::guides::Edit::Add {
            url: server.url("/new.xml"),
            name: Some("Generated second feed".into()),
        }
    } else {
        data::guides::Edit::SetEnabled(feed.feed, feed.enabled)
    };

    let (requested, respond) = server.hold_next_guide();
    let original = Rc::new(Cell::new(None));
    let result = original.clone();
    assert!(data::update_source_guide(owner, source, move |accepted| {
        result.set(Some(accepted));
    }));
    host.until(|| requested.load(Ordering::SeqCst));
    let requests = server.guides.load(Ordering::SeqCst);

    let held = iptv_runtime::boundary_delay::hold_next("store_results", "write");
    let mut edit = std::pin::pin!(data::edit_guides(owner, source, &change));
    host.drive(poll_fn(|cx| {
        assert!(edit.as_mut().poll(cx).is_pending());
        if held.is_entered() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }));
    let repeated = Rc::new(Cell::new(None));
    let result = repeated.clone();
    assert!(data::update_source_guide(owner, source, move |accepted| {
        result.set(Some(accepted));
    }));

    held.release();
    assert_eq!(host.drive(edit).unwrap(), changed);
    respond.send(()).unwrap();
    host.until(|| original.get().is_some() && repeated.get().is_some());
    assert_eq!(
        original.get(),
        Some(!changed),
        "only a changed edit revokes the active download"
    );
    assert_eq!(repeated.get(), Some(changed));
    assert_eq!(
        server.guides.load(Ordering::SeqCst),
        requests + usize::from(changed)
    );
    assert_eq!(
        server.new_guides.load(Ordering::SeqCst),
        usize::from(changed)
    );
}

#[test]
fn a_second_guide_edit_keeps_the_manual_update_waiting_for_configuration() {
    run_with_boundary_holds(
        "a_second_guide_edit_keeps_the_manual_update_waiting_for_configuration",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let source = channel.source;
            data::refresh_guide_status(owner);
            host.until(|| !owner.source_lines(source).is_empty());
            let feed = owner.source_lines(source)[0].source.feed;

            let held = iptv_runtime::boundary_delay::hold_next("store_results", "write");
            let add = data::guides::Edit::Add {
                url: server.url("/new.xml"),
                name: Some("Generated guide".into()),
            };
            let mut first = std::pin::pin!(data::edit_guides(owner, source, &add));
            host.drive(poll_fn(|cx| {
                assert!(first.as_mut().poll(cx).is_pending());
                if held.is_entered() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            }));

            let result = Rc::new(Cell::new(None));
            let saved = result.clone();
            assert!(data::update_source_guide(owner, source, move |accepted| {
                saved.set(Some(accepted));
            }));
            let first_feed_requests = server.guides.load(Ordering::SeqCst);
            let disable = data::guides::Edit::SetEnabled(feed, false);
            assert!(
                host.drive(data::edit_guides(owner, source, &disable))
                    .unwrap()
            );

            held.release();
            assert!(host.drive(first).unwrap());
            host.until(|| result.get().is_some());
            assert_eq!(result.get(), Some(true));
            assert_eq!(server.new_guides.load(Ordering::SeqCst), 1);
            assert_eq!(server.guides.load(Ordering::SeqCst), first_feed_requests);
        },
    );
}

#[test]
fn manual_guide_update_reads_the_first_enabled_feed_before_status_catches_up() {
    run_with_boundary_holds(
        "manual_guide_update_reads_the_first_enabled_feed_before_status_catches_up",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let source = channel.source;
            data::refresh_guide_status(owner);
            host.until(|| !owner.source_lines(source).is_empty());
            let feed = owner.source_lines(source)[0].source.feed;
            let disable = data::guides::Edit::SetEnabled(feed, false);
            assert!(
                host.drive(data::edit_guides(owner, source, &disable))
                    .unwrap()
            );
            data::refresh_guide_status(owner);
            host.until(|| !owner.source_lines(source)[0].source.enabled);

            let held = iptv_runtime::boundary_delay::hold_next("store_results", "read");
            let add = data::guides::Edit::Add {
                url: server.url("/new.xml"),
                name: Some("Generated enabled feed".into()),
            };
            let mut edit = std::pin::pin!(data::edit_guides(owner, source, &add));
            host.drive(poll_fn(|cx| {
                assert!(edit.as_mut().poll(cx).is_pending());
                if held.is_entered() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            }));
            let result = Rc::new(Cell::new(None));
            let saved = result.clone();
            assert!(data::update_source_guide(owner, source, move |accepted| {
                saved.set(Some(accepted));
            }));
            held.release();
            assert!(host.drive(edit).unwrap());
            host.until(|| result.get().is_some());
            assert_eq!(result.get(), Some(true));
            assert_eq!(server.new_guides.load(Ordering::SeqCst), 1);
        },
    );
}

fn update_during_guide_edit(phase: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let source = channel.source;
    data::refresh_guide_status(owner);
    host.until(|| !owner.source_lines(source).is_empty());

    let held = iptv_runtime::boundary_delay::hold_next("store_results", phase);
    let change = data::guides::Edit::Add {
        url: server.url("/new.xml"),
        name: Some("Generated second feed".into()),
    };
    let mut edit = std::pin::pin!(data::edit_guides(owner, source, &change));
    let mut follow_up = None;
    host.drive(poll_fn(|cx| {
        let queued = host.tasks.borrow().len();
        assert!(edit.as_mut().poll(cx).is_pending());
        if host.tasks.borrow().len() > queued {
            // The edit queued its follow-up. Keep it available to poll
            // after the viewer's update has completed.
            follow_up = host.tasks.borrow_mut().pop_back();
        }
        if held.is_entered() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }));
    let (requested, respond) = server.hold_next_guide();
    let result = Rc::new(Cell::new(None));
    let saved = result.clone();
    assert!(data::update_source_guide(owner, source, move |accepted| {
        saved.set(Some(accepted));
    }));
    if phase == "read" {
        host.until(|| requested.load(Ordering::SeqCst));
    }

    held.release();
    assert!(host.drive(edit).unwrap());
    respond.send(()).unwrap();
    host.until(|| result.get().is_some());
    assert_eq!(
        result.get(),
        Some(true),
        "the edit must leave the viewer's update running"
    );
    assert_eq!(
        server.new_guides.load(Ordering::SeqCst),
        1,
        "the update used the committed feeds"
    );

    if phase == "read" {
        let mut follow_up = follow_up.expect("the edit schedules a follow-up check");
        host.drive(poll_fn(|cx| {
            let queued = host.tasks.borrow().len();
            let result = follow_up.as_mut().poll(cx);
            assert_eq!(
                host.tasks.borrow().len(),
                queued,
                "the follow-up must leave the completed viewer update in charge of the next check"
            );
            result
        }));
    }
}

#[test]
fn the_guide_edit_check_downloads_the_new_sources_without_a_manual_update() {
    run_with_boundary_holds(
        "the_guide_edit_check_downloads_the_new_sources_without_a_manual_update",
        check_reads_edited_feeds,
    );
}

#[test]
fn the_edit_rechecks_feeds_after_an_accepted_update_cannot_read_matching() {
    run_with_boundary_holds(
        "the_edit_rechecks_feeds_after_an_accepted_update_cannot_read_matching",
        || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let server = Server::new(now);
            let host = Host::new();
            let owner = &host.owner;
            let (_, channel) = import_fixture(&host, &server, now);
            let source = channel.source;
            host.drive(
                owner
                    .set_setting_and_wait("epg.update", iptv_settings::Value::choice("on_request")),
            )
            .unwrap();
            data::refresh_guide_status(owner);
            host.until(|| !owner.source_lines(source).is_empty());

            let reply = iptv_runtime::boundary_delay::hold_next("store_results", "read");
            let change = data::guides::Edit::Add {
                url: server.url("/new.xml"),
                name: Some("Generated second feed".into()),
            };
            let mut edit = std::pin::pin!(data::edit_guides(owner, source, &change));
            let mut follow_up = None;
            host.drive(poll_fn(|cx| {
                let queued = host.tasks.borrow().len();
                assert!(edit.as_mut().poll(cx).is_pending());
                if host.tasks.borrow().len() > queued {
                    follow_up = host.tasks.borrow_mut().pop_back();
                }
                if reply.is_entered() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            }));
            reply.release();
            assert!(host.drive(edit).unwrap());

            // Temporarily make matching, which reads channel_overlays, fail
            // after admission has already read the enabled feed configuration.
            let database =
                rusqlite::Connection::open(host._directory.path().join("iptv.sqlite")).unwrap();
            database
                .pragma_update(None, "key", format!("x'{}'", "71".repeat(32)))
                .unwrap();
            database
                .execute_batch("ALTER TABLE channel_overlays RENAME TO held_channel_overlays")
                .unwrap();
            let result = Rc::new(Cell::new(None));
            let accepted = result.clone();
            assert!(data::update_source_guide(owner, source, move |success| {
                accepted.set(Some(success));
            }));
            host.until(|| result.get().is_some());
            assert_eq!(result.get(), Some(true), "the worker was admitted");
            assert_eq!(server.new_guides.load(Ordering::SeqCst), 0);

            database
                .execute_batch("ALTER TABLE held_channel_overlays RENAME TO channel_overlays")
                .unwrap();
            let mut follow_up = follow_up.expect("a committed edit schedules a follow-up check");
            host.drive(poll_fn(|cx| {
                let queued = host.tasks.borrow().len();
                let ready = follow_up.as_mut().poll(cx);
                if ready.is_ready() {
                    assert_eq!(
                        host.tasks.borrow().len(),
                        queued + 1,
                        "a worker that did not answer cannot suppress the edit's check"
                    );
                }
                ready
            }));
            host.until(|| server.new_guides.load(Ordering::SeqCst) == 1);
        },
    );
}

fn check_reads_edited_feeds() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let server = Server::new(now);
    let host = Host::new();
    let owner = &host.owner;
    let (_, channel) = import_fixture(&host, &server, now);
    let held = iptv_runtime::boundary_delay::hold_next("store_results", "read");
    let change = data::guides::Edit::Add {
        url: server.url("/new.xml"),
        name: Some("Generated second feed".into()),
    };
    let mut edit = std::pin::pin!(data::edit_guides(owner, channel.source, &change));
    host.drive(poll_fn(|cx| {
        assert!(edit.as_mut().poll(cx).is_pending());
        if held.is_entered() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }));
    host.until(|| server.new_guides.load(Ordering::SeqCst) == 1);
    held.release();
    assert!(host.drive(edit).unwrap());
}
