//! One runtime sharing its library with another, over loopback Iroh QUIC and
//! mDNS, with encrypted SQLCipher stores.

#![cfg(feature = "test-support")]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Wake};
use std::time::{Duration, Instant};

use iptv_providers::model::{ContentKind, M3uSourceConfig, Source, SourceConfig};
use iptv_providers::{ContentId, SecretUrl};
use iptv_runtime::sync::{SyncCounts, SyncFailure, SyncPhase, SyncScope, TicketPurpose};
use iptv_runtime::{LocalTask, Ports, Runtime};
use iptv_store_sqlite::{DatabaseKey, Store};
use iptv_sync::nearby::NearbyNetwork;

const WAIT: Duration = Duration::from_secs(30);

struct Unpark(std::thread::Thread);
impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

#[derive(Default)]
struct LocalTasks {
    tasks: RefCell<Vec<LocalTask>>,
}

impl LocalTasks {
    fn push(&self, task: LocalTask) {
        self.tasks.borrow_mut().push(task);
    }

    fn poll_all(&self, cx: &mut Context<'_>) {
        loop {
            let mut batch = std::mem::take(&mut *self.tasks.borrow_mut());
            if batch.is_empty() {
                return;
            }
            let mut pending = Vec::new();
            let mut progressed = false;
            for mut task in batch.drain(..) {
                if task.as_mut().poll(cx).is_pending() {
                    pending.push(task);
                } else {
                    progressed = true;
                }
            }
            let spawned_more = !self.tasks.borrow().is_empty();
            let mut rest = self.tasks.borrow_mut();
            pending.append(&mut rest);
            *rest = pending;
            if !progressed && !spawned_more {
                return;
            }
        }
    }

    fn run_until(&self, timeout: Duration, mut done: impl FnMut() -> bool) {
        let waker = Arc::new(Unpark(std::thread::current())).into();
        let mut cx = Context::from_waker(&waker);
        let deadline = Instant::now() + timeout;
        loop {
            self.poll_all(&mut cx);
            if done() {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for sync condition");
            std::thread::park_timeout(remaining.min(Duration::from_millis(25)));
        }
    }
}

const KEY: [u8; 32] = [0xA1; 32];

/// A device on `nearby`, if given, whose library holds `playlist`, with one
/// favorite and one watched channel.
fn device(
    root: &Path,
    playlist: Option<&str>,
    nearby: Option<&str>,
    tasks: &Rc<LocalTasks>,
) -> Rc<Runtime> {
    if let Some(name) = playlist {
        let mut store = open(root);
        let id = store
            .add_source(&Source {
                name: name.to_owned(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new(format!("https://synthetic.invalid/{name}.m3u")),
                    origin: None,
                    user_agent: None,
                    referrer: None,
                }),
            })
            .unwrap();
        let channel = ContentId::from_stored("ch-1");
        store.set_favorite(id, &channel, true).unwrap();
        store
            .record_watch(id, &channel, ContentKind::Live, 1_700_000_000, None)
            .unwrap();
    }
    let owner = Rc::new(Runtime::new(Ports::new(root.into(), |_| {
        Ok(DatabaseKey::from_bytes(KEY))
    })));
    owner.start_services();
    owner.set_sync_network_for_test(nearby.map(NearbyNetwork::loopback));
    let q = Rc::clone(tasks);
    owner.bind_tasks(
        move |task| q.push(task),
        |_| Box::pin(std::future::pending()),
    );
    owner
}

fn open(root: &Path) -> Store {
    Store::open_encrypted(root.join("iptv.sqlite"), &DatabaseKey::from_bytes(KEY)).unwrap()
}

fn playlists(root: &Path) -> Vec<String> {
    let state = open(root).export_sync_state(SyncScope::ALL).unwrap();
    state.sources.iter().map(|s| s.name.clone()).collect()
}

fn phase(device: &Runtime) -> SyncPhase {
    device.sync_status().phase
}

const ONE_OF_EACH: SyncCounts = SyncCounts {
    playlists: 1,
    favorites: 1,
    history: 1,
};

#[test]
fn a_scanned_code_copies_the_library_one_way() {
    let (study, phone) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let sharer = device(study.path(), Some("study"), None, &tasks);
    let importer = device(phone.path(), Some("phone"), None, &tasks);

    sharer.share_library("Study PC".to_owned());
    tasks.run_until(WAIT, || matches!(phase(&sharer), SyncPhase::Sharing { .. }));
    let SyncPhase::Sharing { ticket, .. } = phase(&sharer) else {
        unreachable!()
    };
    let debug = format!("{:?}", phase(&sharer));
    assert!(!debug.contains(&ticket), "{debug}");

    importer.import_with_code(&ticket, "Phone".to_owned());
    assert_eq!(
        phase(&importer),
        SyncPhase::Importing {
            device_name: "Study PC".to_owned(),
            code: None,
        }
    );
    tasks.run_until(WAIT, || {
        matches!(phase(&sharer), SyncPhase::Shared { .. })
            && matches!(phase(&importer), SyncPhase::Imported { .. })
    });
    assert_eq!(
        phase(&sharer),
        SyncPhase::Shared {
            device_name: "Phone".to_owned(),
            counts: ONE_OF_EACH,
        }
    );
    assert_eq!(
        phase(&importer),
        SyncPhase::Imported {
            device_name: "Study PC".to_owned(),
            counts: ONE_OF_EACH,
        }
    );
    assert_eq!(playlists(phone.path()), ["phone", "study"]);
    assert_eq!(playlists(study.path()), ["study"], "nothing flows back");
}

#[test]
fn a_device_that_scans_the_new_ones_code_sends_its_library_there() {
    let (phone, tv) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let sender = device(phone.path(), Some("phone"), None, &tasks);
    let receiver = device(tv.path(), None, None, &tasks);

    receiver.receive_library("Bedroom TV".to_owned());
    tasks.run_until(WAIT, || {
        matches!(phase(&receiver), SyncPhase::Receiving { .. })
    });
    let SyncPhase::Receiving { ticket, number, .. } = phase(&receiver) else {
        unreachable!()
    };
    assert_eq!(number, None, "nobody could find it nearby");
    let debug = format!("{:?}", phase(&receiver));
    assert!(!debug.contains(&ticket), "{debug}");

    // Scanned on the Import screen, it must not send anything.
    sender.import_with_code(&ticket, "Phone".to_owned());
    assert_eq!(
        phase(&sender),
        SyncPhase::Failed(SyncFailure::WrongDirection)
    );

    sender.send_with_code(&ticket, "Phone".to_owned());
    tasks.run_until(WAIT, || {
        matches!(phase(&sender), SyncPhase::Shared { .. })
            && matches!(phase(&receiver), SyncPhase::Imported { .. })
    });
    assert_eq!(
        phase(&sender),
        SyncPhase::Shared {
            device_name: "Bedroom TV".to_owned(),
            counts: ONE_OF_EACH,
        }
    );
    assert_eq!(playlists(tv.path()), ["phone"]);
}

#[test]
fn a_locked_channel_is_locked_on_the_device_that_imports_it() {
    use iptv_core::parental::Target;
    let (study, phone) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let sharer = device(study.path(), Some("study"), None, &tasks);
    let importer = device(phone.path(), None, None, &tasks);
    let mut store = open(study.path());
    let source = store.sources().unwrap()[0].id;
    let locked = Target::live(source.0, "ch-1");
    store.set_parental_blocked(&locked, true).unwrap();
    drop(store);

    let ready = Rc::new(std::cell::Cell::new(0));
    for device in [&sharer, &importer] {
        let (device, ready) = (Rc::clone(device), Rc::clone(&ready));
        tasks.push(Box::pin(async move {
            device.parental_refresh().await.unwrap();
            ready.set(ready.get() + 1);
        }));
    }
    tasks.run_until(WAIT, || ready.get() == 2);
    sharer
        .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
        .unwrap();

    sharer.share_library("Study PC".to_owned());
    tasks.run_until(WAIT, || matches!(phase(&sharer), SyncPhase::Sharing { .. }));
    let SyncPhase::Sharing { ticket, .. } = phase(&sharer) else {
        unreachable!()
    };
    importer.import_with_code(&ticket, "Phone".to_owned());
    tasks.run_until(WAIT, || {
        matches!(phase(&importer), SyncPhase::Imported { .. })
    });
    let source = open(phone.path()).sources().unwrap()[0].id;
    assert!(!importer.parental_allowed(&Target::live(source.0, "ch-1")));
    assert!(importer.parental_allowed(&Target::live(source.0, "ch-2")));
    assert!(
        !importer.parental_has_pin(),
        "the PIN stays where it was set"
    );
}

#[test]
fn a_pin_keeps_the_library_from_being_shared_or_changed() {
    let home = tempfile::tempdir().unwrap();
    let tasks = Rc::new(LocalTasks::default());
    let device = device(home.path(), Some("study"), None, &tasks);
    let ready = Rc::new(std::cell::Cell::new(false));
    tasks.push(Box::pin({
        let (device, ready) = (Rc::clone(&device), Rc::clone(&ready));
        async move {
            device.parental_refresh().await.unwrap();
            let pin = iptv_core::parental::Pin::parse("2468").unwrap();
            device.parental_change_pin(None, pin).await.unwrap();
            ready.set(true);
        }
    }));
    tasks.run_until(WAIT, || ready.get());
    device.parental_lock_settings();

    let ticket = |purpose| {
        iptv_sync::SyncTicket {
            purpose,
            endpoint_id: [7; 32],
            relay_url: None,
            direct_addrs: Vec::new(),
            token: [7; 16],
            device_name: "Other".to_owned(),
        }
        .encode()
    };
    let name = || "Study PC".to_owned();
    let tries: [&dyn Fn(); 4] = [
        &|| device.share_library(name()),
        &|| device.receive_library(name()),
        &|| device.import_with_code(&ticket(TicketPurpose::Share), name()),
        &|| device.send_with_code(&ticket(TicketPurpose::Receive), name()),
    ];
    for attempt in tries {
        device.cancel_sync();
        attempt();
        assert_eq!(phase(&device), SyncPhase::Failed(SyncFailure::Locked));
    }

    // Locking again ends a share that was allowed, and so does leaving the app.
    let locks: [&dyn Fn(); 2] = [&|| device.parental_lock_settings(), &|| {
        device.set_foreground(false);
    }];
    for lock in locks {
        let unlocked = Rc::new(std::cell::Cell::new(false));
        tasks.push(Box::pin({
            let (device, unlocked) = (Rc::clone(&device), Rc::clone(&unlocked));
            async move {
                let pin = iptv_core::parental::Pin::parse("2468").unwrap();
                let settings = iptv_core::parental::Target::settings();
                let grant = device.parental_verify_pin(settings, pin).await.unwrap();
                assert!(device.parental_grant(grant).is_ok());
                unlocked.set(true);
            }
        }));
        tasks.run_until(WAIT, || unlocked.get());
        device.share_library(name());
        tasks.run_until(WAIT, || matches!(phase(&device), SyncPhase::Sharing { .. }));
        lock();
        assert_eq!(phase(&device), SyncPhase::Failed(SyncFailure::Locked));
    }
}

#[test]
fn a_waiting_device_gets_the_library_once_its_number_is_typed() {
    let (study, tv) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let sender = device(study.path(), Some("study"), Some("rt-num"), &tasks);
    let receiver = device(tv.path(), None, Some("rt-num"), &tasks);

    sender.share_library("Study PC".to_owned());
    sender.find_sync_devices(TicketPurpose::Receive);
    receiver.receive_library("Bedroom TV".to_owned());
    tasks.run_until(WAIT, || !sender.sync_status().nearby.is_empty());
    let found = sender.sync_status().nearby;
    assert_eq!(found.len(), 1, "a sharing device is not listed: {found:?}");
    assert_eq!(found[0].device_name, "Bedroom TV");
    let SyncPhase::Receiving {
        number: Some(number),
        ..
    } = phase(&receiver)
    else {
        panic!("no number on the waiting device")
    };
    assert!(!format!("{:?}", phase(&receiver)).contains(&number));

    let wrong = format!("{:06}", (number.parse::<u32>().unwrap() + 1) % 1_000_000);
    sender.send_to_device(&found[0].id, wrong, "Study PC".to_owned());
    tasks.run_until(WAIT, || {
        phase(&sender) == SyncPhase::Failed(SyncFailure::WrongNumber)
    });
    assert!(playlists(tv.path()).is_empty());

    sender.send_to_device(&found[0].id, number, "Study PC".to_owned());
    tasks.run_until(WAIT, || {
        matches!(phase(&sender), SyncPhase::Shared { .. })
            && matches!(phase(&receiver), SyncPhase::Imported { .. })
    });
    assert_eq!(playlists(tv.path()), ["study"]);
}

#[test]
fn a_nearby_device_is_found_approved_against_one_number_and_imported() {
    let (study, office) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let sharer = device(study.path(), Some("study"), Some("rt-pair"), &tasks);
    let importer = device(office.path(), None, Some("rt-pair"), &tasks);

    importer.find_sync_devices(TicketPurpose::Share);
    sharer.share_library("Study PC".to_owned());
    tasks.run_until(WAIT, || !importer.sync_status().nearby.is_empty());
    let found = importer.sync_status().nearby.remove(0);
    assert_eq!(found.device_name, "Study PC");

    let ask = || {
        importer.import_from_device(&found.id, "Office PC".to_owned());
        tasks.run_until(WAIT, || {
            matches!(phase(&importer), SyncPhase::Importing { code: Some(_), .. })
                && matches!(
                    phase(&sharer),
                    SyncPhase::Sharing {
                        request: Some(_),
                        ..
                    }
                )
        });
        let SyncPhase::Importing { code, .. } = phase(&importer) else {
            unreachable!()
        };
        let SyncPhase::Sharing { request, .. } = phase(&sharer) else {
            unreachable!()
        };
        let request = request.unwrap();
        assert_eq!(request.device_name, "Office PC");
        assert_eq!(code, Some(request.code));
        request.id
    };

    let first = ask();
    sharer.answer_sync_request(first, false);
    tasks.run_until(WAIT, || {
        phase(&importer) == SyncPhase::Failed(SyncFailure::Declined)
    });
    assert!(playlists(office.path()).is_empty());

    let second = ask();
    assert_ne!(first, second);
    sharer.answer_sync_request(first, true);
    assert!(
        matches!(phase(&sharer), SyncPhase::Sharing { request: Some(request), .. } if request.id == second)
    );
    sharer.answer_sync_request(second, true);
    tasks.run_until(WAIT, || {
        matches!(phase(&sharer), SyncPhase::Shared { .. })
            && matches!(phase(&importer), SyncPhase::Imported { .. })
    });
    assert_eq!(playlists(office.path()), ["study"]);

    // Sharing is over, so the device leaves the list by itself.
    tasks.run_until(WAIT, || importer.sync_status().nearby.is_empty());
    importer.leave_sync();
    assert_eq!(phase(&importer), SyncPhase::Idle);
}

#[test]
fn unusable_input_fails_with_its_reason_and_a_scope_change_ends_sharing() {
    let (empty, study) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tasks = Rc::new(LocalTasks::default());
    let blank = device(empty.path(), None, None, &tasks);

    blank.import_with_code("not a code", "Phone".to_owned());
    assert_eq!(phase(&blank), SyncPhase::Failed(SyncFailure::InvalidCode));
    blank.import_with_code("patina-sync:v1:eyJ4Ijox", "Phone".to_owned());
    assert_eq!(phase(&blank), SyncPhase::Failed(SyncFailure::Incompatible));
    blank.share_library("Phone".to_owned());
    tasks.run_until(WAIT, || {
        phase(&blank) == SyncPhase::Failed(SyncFailure::NothingToShare)
    });

    let sharer = device(study.path(), Some("study"), None, &tasks);
    let nothing = SyncScope {
        playlists: false,
        favorites_and_organization: false,
        watch_history: false,
    };
    sharer.set_sync_scope(nothing);
    sharer.share_library("Study PC".to_owned());
    assert_eq!(phase(&sharer), SyncPhase::Failed(SyncFailure::EmptyScope));

    sharer.set_sync_scope(SyncScope::ALL);
    sharer.share_library("Study PC".to_owned());
    tasks.run_until(WAIT, || matches!(phase(&sharer), SyncPhase::Sharing { .. }));
    sharer.set_sync_scope(nothing);
    assert_eq!(phase(&sharer), SyncPhase::Idle);
}

#[test]
fn the_receiving_tv_reviews_setup_before_the_library_changes() {
    use iptv_settings::keys;
    use iptv_sync::{DeviceSetup, GuideChoices};

    for (refusal, library) in [
        (Some(SyncFailure::Declined), true),
        (Some(SyncFailure::ProfileUnavailable), true),
        (Some(SyncFailure::ProfileUnavailable), false),
        (None, true),
        (None, false),
    ] {
        let (phone, tv) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let tasks = Rc::new(LocalTasks::default());
        let sender = device(phone.path(), Some("phone"), None, &tasks);
        let receiver = device(tv.path(), None, None, &tasks);
        let before = receiver.setting_flag(keys::SHOW_RECENT);
        let owner = Rc::downgrade(&receiver);
        let reviewed = Rc::new(std::cell::Cell::new(false));
        let seen = Rc::clone(&reviewed);
        receiver.receive_setup(
            "TV".into(),
            Some(Box::new(move |setup, counts| {
                Box::pin(async move {
                    let owner = owner.upgrade().unwrap();
                    if library {
                        assert_eq!(counts, ONE_OF_EACH);
                    } else {
                        assert!(counts.is_empty());
                    }
                    assert!(playlists(owner.data_dir()).is_empty());
                    assert!(setup.profile.as_deref() == Some("synthetic"));
                    seen.set(true);
                    if let Some(reason) = refusal {
                        return Err(reason);
                    }
                    Ok(Box::pin(async move {
                        assert_eq!(playlists(owner.data_dir()).len(), usize::from(library));
                        assert!(
                            owner
                                .apply_guide_choices(setup.guide.unwrap(), owner.sync_generation())
                                .await
                        );
                        Ok(())
                    }) as iptv_runtime::sync::ApplySetup)
                })
            })),
        );
        tasks.run_until(WAIT, || {
            matches!(phase(&receiver), SyncPhase::Receiving { .. })
        });
        let SyncPhase::Receiving { ticket, .. } = phase(&receiver) else {
            unreachable!()
        };
        if !library {
            sender.set_sync_scope(SyncScope {
                playlists: false,
                favorites_and_organization: false,
                watch_history: false,
            });
        }
        sender.send_setup(
            &ticket,
            "Phone".into(),
            Some(DeviceSetup {
                guide: Some(GuideChoices {
                    favorites: true,
                    recent: !before,
                    all_channels: true,
                }),
                profile: Some("synthetic".into()),
            }),
        );
        tasks.run_until(WAIT, || {
            matches!(
                phase(&receiver),
                SyncPhase::Imported { .. } | SyncPhase::Failed(_)
            ) && matches!(
                phase(&sender),
                SyncPhase::Shared { .. } | SyncPhase::Failed(_)
            )
        });
        assert!(reviewed.get());
        if let Some(reason) = refusal {
            let reported = if reason == SyncFailure::Declined {
                reason
            } else {
                SyncFailure::RemoteSaveFailed
            };
            assert_eq!(phase(&sender), SyncPhase::Failed(reported));
            assert_eq!(phase(&receiver), SyncPhase::Failed(reason));
        }
        let accept = refusal.is_none();
        assert_eq!(matches!(phase(&sender), SyncPhase::Shared { .. }), accept);
        assert_eq!(
            matches!(phase(&receiver), SyncPhase::Imported { .. }),
            accept
        );
        assert_eq!(playlists(tv.path()).len(), usize::from(accept && library));
        assert_eq!(receiver.setting_flag(keys::SHOW_RECENT), before != accept);
    }
}

#[test]
fn a_queued_restore_blocks_incoming_device_sync_import() {
    let tasks = Rc::new(LocalTasks::default());
    let phone = tempfile::tempdir().unwrap();
    let tv_root = tempfile::tempdir().unwrap();
    let tv_dir = tv_root.path().join("data");
    std::fs::create_dir_all(&tv_dir).unwrap();
    let sender = device(phone.path(), Some("Generated shared"), None, &tasks);
    let receiver = device(&tv_dir, None, None, &tasks);

    // Stage the pending-restore marker inside tv_root so TempDir cleans it on drop.
    let pending = iptv_runtime::backup::sibling(&tv_dir, "restore-pending");
    std::fs::create_dir_all(&pending).unwrap();
    assert!(receiver.restore_is_pending());

    receiver.receive_library("TV".into());
    tasks.run_until(WAIT, || {
        matches!(phase(&receiver), SyncPhase::Receiving { .. })
    });
    let SyncPhase::Receiving { ticket, .. } = phase(&receiver) else {
        unreachable!()
    };
    sender.send_with_code(&ticket, "Phone".into());
    tasks.run_until(WAIT, || {
        matches!(
            phase(&receiver),
            SyncPhase::Imported { .. } | SyncPhase::Failed(_)
        ) && matches!(
            phase(&sender),
            SyncPhase::Shared { .. } | SyncPhase::Failed(_)
        )
    });
    assert_eq!(
        phase(&receiver),
        SyncPhase::Failed(SyncFailure::LibrarySaveFailed)
    );
    assert_eq!(
        phase(&sender),
        SyncPhase::Failed(SyncFailure::RemoteSaveFailed)
    );
    assert!(
        playlists(&tv_dir).is_empty(),
        "incoming device sync mutated library while a native restore was pending"
    );
}

#[test]
fn guide_choices_round_trip_all_eight_combinations_without_transferring_other_settings() {
    use iptv_settings::{Value, keys};
    use iptv_sync::GuideChoices;

    let tasks = Rc::new(LocalTasks::default());
    let phone = tempfile::tempdir().unwrap();
    let tv = tempfile::tempdir().unwrap();
    let sender = device(phone.path(), None, None, &tasks);
    let receiver = device(tv.path(), None, None, &tasks);

    // Distinct non-portable settings on sender vs receiver must stay untouched.
    sender
        .set_setting(keys::CLOCK.as_str(), Value::choice("h24"))
        .unwrap();
    sender
        .set_setting(
            keys::GUIDE_SHOW_CHANNEL_NUMBERS.as_str(),
            Value::Bool(false),
        )
        .unwrap();
    sender
        .set_setting(keys::PLAYLIST_SORT.as_str(), Value::choice("name"))
        .unwrap();
    sender
        .set_setting(keys::FONT_SIZE.as_str(), Value::choice("large"))
        .unwrap();

    receiver
        .set_setting(keys::CLOCK.as_str(), Value::choice("h12"))
        .unwrap();
    receiver
        .set_setting(keys::GUIDE_SHOW_CHANNEL_NUMBERS.as_str(), Value::Bool(true))
        .unwrap();
    receiver
        .set_setting(keys::PLAYLIST_SORT.as_str(), Value::choice("added"))
        .unwrap();
    receiver
        .set_setting(keys::FONT_SIZE.as_str(), Value::choice("small"))
        .unwrap();

    for bits in 0u8..8 {
        let favorites = (bits & 1) != 0;
        let recent = (bits & 2) != 0;
        let all_channels = (bits & 4) != 0;

        sender
            .set_setting(keys::SHOW_FAVORITES.as_str(), Value::Bool(favorites))
            .unwrap();
        sender
            .set_setting(keys::SHOW_RECENT.as_str(), Value::Bool(recent))
            .unwrap();
        sender
            .set_setting(keys::SHOW_ALL_CHANNELS.as_str(), Value::Bool(all_channels))
            .unwrap();

        receiver
            .set_setting(keys::SHOW_FAVORITES.as_str(), Value::Bool(!favorites))
            .unwrap();
        receiver
            .set_setting(keys::SHOW_RECENT.as_str(), Value::Bool(!recent))
            .unwrap();
        receiver
            .set_setting(keys::SHOW_ALL_CHANNELS.as_str(), Value::Bool(!all_channels))
            .unwrap();

        let choices = GuideChoices {
            favorites: sender.setting_flag(keys::SHOW_FAVORITES),
            recent: sender.setting_flag(keys::SHOW_RECENT),
            all_channels: sender.setting_flag(keys::SHOW_ALL_CHANNELS),
        };
        assert_eq!(
            (choices.favorites, choices.recent, choices.all_channels),
            (favorites, recent, all_channels)
        );

        let apply = |choices: GuideChoices, generation: u64| {
            let outcome = Rc::new(std::cell::Cell::new(None));
            let done = Rc::clone(&outcome);
            let target = Rc::clone(&receiver);
            tasks.push(Box::pin(async move {
                done.set(Some(target.apply_guide_choices(choices, generation).await));
            }));
            tasks.run_until(WAIT, || outcome.get().is_some());
            outcome.get().unwrap()
        };

        // Stale sync generation refuses the write without mutating receiver settings.
        let generation = receiver.sync_generation();
        assert!(!apply(choices, generation.wrapping_add(1)));
        assert_eq!(receiver.setting_flag(keys::SHOW_FAVORITES), !favorites);
        assert_eq!(receiver.setting_flag(keys::SHOW_RECENT), !recent);
        assert_eq!(
            receiver.setting_flag(keys::SHOW_ALL_CHANNELS),
            !all_channels
        );

        // Current generation applies all three portable guide choices and nothing else.
        assert!(apply(choices, generation));
        assert_eq!(receiver.setting_flag(keys::SHOW_FAVORITES), favorites);
        assert_eq!(receiver.setting_flag(keys::SHOW_RECENT), recent);
        assert_eq!(receiver.setting_flag(keys::SHOW_ALL_CHANNELS), all_channels);

        assert_eq!(receiver.setting_choice(keys::CLOCK), "h12");
        assert!(receiver.setting_flag(keys::GUIDE_SHOW_CHANNEL_NUMBERS));
        assert_eq!(receiver.setting_choice(keys::PLAYLIST_SORT), "added");
        assert_eq!(receiver.setting_choice(keys::FONT_SIZE), "small");
    }

    assert!(sender.drain_services());
    assert!(receiver.drain_services());
}
