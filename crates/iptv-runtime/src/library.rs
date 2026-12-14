//! Library snapshots, refresh tickets and named persistence commands.
use crate::error::AdapterError as StoreError;
use crate::model::Activity;
use crate::model::StoredSource;
use iptv_import::CancelToken;
use iptv_library::{Playlist, SourceId, SourcePolicy};
use iptv_providers::model::Source;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
pub type ImportCompletion = Rc<ImportWork>;
pub use crate::state::ImportWork;
pub fn import_completion(cancel: CancelToken) -> ImportCompletion {
    Rc::new(ImportWork {
        finished: Cell::new(false),
        catalog_done: Cell::new(false),
        stored_catalog_generation: Cell::new(None),
        guide_source_read: Cell::new(None),
        cancel,
        guide: CancelToken::new(),
        superseded: Cell::new(false),
        waiting: RefCell::default(),
    })
}
pub fn track_import(owner: &super::Runtime, source: SourceId, completion: &ImportCompletion) {
    owner.cancel_guide_check(source);
    let replaced = owner
        .imports
        .completions
        .with(|jobs| jobs.borrow_mut().insert(source, Rc::downgrade(completion)));
    if let Some(replaced) = replaced.and_then(|job| job.upgrade())
        && !Rc::ptr_eq(&replaced, completion)
    {
        replaced.superseded.set(true);
    }
}
/// An Add learns its source ID only after saving. A newer known-source job may
/// already own that ID by then, including a worker that has just completed.
pub fn track_added_import(owner: &super::Runtime, source: SourceId, completion: &ImportCompletion) {
    owner.imports.completions.with(|jobs| {
        jobs.borrow_mut()
            .entry(source)
            .or_insert_with(|| Rc::downgrade(completion));
    });
}
pub type ImportRevision = Option<Weak<ImportWork>>;
pub fn import_revision(owner: &super::Runtime, source: SourceId) -> ImportRevision {
    owner
        .imports
        .completions
        .with(|jobs| jobs.borrow().get(&source).cloned())
}
pub fn import_revision_is_current(
    owner: &super::Runtime,
    source: SourceId,
    revision: &ImportRevision,
) -> bool {
    match (import_revision(owner, source), revision) {
        (None, None) => true,
        (Some(current), Some(previous)) => Weak::ptr_eq(&current, previous),
        _ => false,
    }
}
pub fn pending_import(owner: &super::Runtime, source: SourceId) -> Option<ImportCompletion> {
    owner
        .imports
        .completions
        .with(|jobs| jobs.borrow().get(&source).and_then(Weak::upgrade))
        .filter(|job| !job.finished())
}
pub fn import_is_current(
    owner: &super::Runtime,
    source: SourceId,
    completion: &ImportCompletion,
) -> bool {
    owner.imports.completions.with(|jobs| {
        jobs.borrow()
            .get(&source)
            .and_then(Weak::upgrade)
            .is_some_and(|current| Rc::ptr_eq(&current, completion))
    })
}
pub fn revoke_import_handoff(owner: &super::Runtime, source: SourceId) {
    if let Some(writes) = owner
        .imports
        .guide_source_writes
        .borrow_mut()
        .get_mut(&source)
    {
        writes.update_epoch = writes.update_epoch.wrapping_add(1);
    }
    revoke_guide_source_handoff(owner, source);
}

/// A committed feed edit revokes old work without canceling a viewer
/// update that is waiting to see whether the feed changed.
pub(crate) fn revoke_guide_source_handoff(owner: &super::Runtime, source: SourceId) {
    owner.repairs.borrow_mut().revoke(source);
    if let Some(job) = owner.imports.completions.with(|jobs| {
        jobs.borrow_mut()
            .remove(&source)
            .and_then(|job| job.upgrade())
    }) {
        // Guide edits may happen during a source's authentication/catalog
        // phase. Revoke handoff then, but let that phase establish playback.
        job.cancel_guide();
    }
}
/// A guide action replaces `source`'s pending work: revokes its handoff
/// ([`revoke_import_handoff`]) and returns that work when this canceled
/// it (its guide phase). Such work only has to unwind, which what follows
/// may wait for; an import still fetching its playlist goes on and is not
/// returned.
pub fn supersede_import(owner: &super::Runtime, source: SourceId) -> Option<ImportCompletion> {
    let pending = pending_import(owner, source);
    revoke_import_handoff(owner, source);
    pending.filter(|job| job.cancel.is_canceled())
}
/// [`supersede_import`] by newer work for `source` (an update asked for):
/// the replaced work leaves the next guide check to it
/// (`ImportWork::superseded`).
pub fn replace_import(owner: &super::Runtime, source: SourceId) -> Option<ImportCompletion> {
    if let Some(pending) = pending_import(owner, source) {
        pending.superseded.set(true);
    }
    supersede_import(owner, source)
}
pub fn reset_imports(owner: &super::Runtime) {
    for writes in owner.imports.guide_source_writes.borrow_mut().values_mut() {
        writes.update_epoch = writes.update_epoch.wrapping_add(1);
    }
    owner.imports.completions.with(|jobs| {
        for job in jobs
            .borrow_mut()
            .drain()
            .filter_map(|(_, job)| job.upgrade())
        {
            job.cancel.cancel();
        }
    });
}

pub use crate::state::LibrarySnapshot as Snapshot;

pub fn install(owner: &super::Runtime, snapshot: Snapshot) -> bool {
    owner.catalog.library_snapshot().with(|current| {
        let changed = current.borrow().as_ref() != Some(&snapshot);
        *current.borrow_mut() = Some(snapshot);
        changed
    })
}

/// The stored playlists in list order.
fn playlists_native(owner: &super::Runtime) -> Result<Vec<Playlist>, StoreError> {
    let mut playlists = owner.catalog.library_snapshot().with(|snapshot| {
        snapshot
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.playlists.clone())
            .ok_or(StoreError::Unavailable("library is loading"))
    })?;
    let order = owner.settings().choice(
        iptv_settings::keys::PLAYLIST_SORT,
        &iptv_settings::Target::Global,
    );
    sort_playlists(&mut playlists, order);
    Ok(playlists)
}

/// The source IDs are assigned on insertion. They retain the order the
/// surviving playlists were added in, even after changes to manual positions.
fn sort_playlists(playlists: &mut [Playlist], order: &str) {
    match order {
        "added" => playlists.sort_by_key(|p| p.id),
        "name" => playlists.sort_by_cached_key(|p| p.name.to_lowercase()),
        _ => {}
    }
}

pub fn reorder_sources(
    owner: &super::Runtime,
    order: Vec<SourceId>,
) -> impl std::future::Future<Output = Result<(), StoreError>> + use<> {
    owner
        .services()
        .catalog()
        .set_source_order(order, owner.parental_snapshot())
}
pub fn newest(owner: &super::Runtime) -> Result<Option<StoredSource>, StoreError> {
    newest_excluding(owner, None)
}

pub(crate) fn newest_excluding(
    owner: &super::Runtime,
    excluded: Option<SourceId>,
) -> Result<Option<StoredSource>, StoreError> {
    let eligible = |p: &Playlist| Some(p.id) != excluded && p.policy.enabled;
    owner.catalog.library_snapshot().with(|snapshot| {
        let snapshot = snapshot.borrow();
        let snapshot = snapshot
            .as_ref()
            .ok_or(StoreError::Unavailable("library is loading"))?;
        let active = snapshot.active.filter(|id| {
            snapshot
                .playlists
                .iter()
                .any(|p| p.id == *id && eligible(p))
        });
        let selected = active.or_else(|| {
            snapshot
                .playlists
                .iter()
                .rev()
                .find(|p| eligible(p))
                .map(|p| p.id)
        });
        Ok(selected.and_then(|id| snapshot.details.get(&id).cloned()))
    })
}

fn policy_native(owner: &super::Runtime, id: SourceId) -> Result<SourcePolicy, StoreError> {
    playlists(owner)
        .map_err(crate::Error::into_store_error)?
        .into_iter()
        .find(|source| source.id == id)
        .map(|source| source.policy)
        .ok_or(StoreError::SourceNotFound(id))
}

pub fn load(owner: &super::Runtime, id: SourceId) -> Option<StoredSource> {
    owner.catalog.library_snapshot().with(|snapshot| {
        snapshot
            .borrow()
            .as_ref()
            .and_then(|snapshot| snapshot.details.get(&id).cloned())
    })
}

pub fn running(owner: &super::Runtime, id: SourceId) -> bool {
    owner.imports.imports.with(|r| r.borrow().contains_key(&id))
}

/// [`cancel_running`] for a newer import of `id` that starts now: the
/// canceled work leaves the next guide check to it
/// (`ImportWork::superseded`). Not for a playlist that is being deleted or
/// switched off: when that fails the playlist stays, and its canceled
/// work still has to keep its check.
pub fn replace_running(owner: &super::Runtime, id: SourceId) {
    if let Some(pending) = pending_import(owner, id) {
        pending.superseded.set(true);
    }
    cancel_running(owner, id);
}

pub fn cancel_running(owner: &super::Runtime, id: SourceId) {
    owner.cancel_guide_check(id);
    revoke_import_handoff(owner, id);
    if let Some((_, token)) = owner.imports.imports.with(|r| r.borrow_mut().remove(&id)) {
        log::info!("iptv data: canceling the running import of source {}", id.0);
        token.cancel();
    }
}

/// Stored playlist `id` with its details (secrets included: for the
/// details form only, never shown or logged).
pub fn source_details(owner: &super::Runtime, id: SourceId) -> Option<Source> {
    load(owner, id).map(|stored| stored.source)
}

pub fn snapshot(
    owner: &super::Runtime,
) -> impl std::future::Future<Output = Result<Snapshot, StoreError>> + use<> {
    owner.services().catalog().snapshot()
}

pub(crate) fn update_policy(
    owner: &super::Runtime,
    id: SourceId,
    incarnation: Option<String>,
    access: crate::parental::Snapshot,
    edit: impl FnOnce(&mut iptv_library::SourcePolicy) + Send + 'static,
) -> impl std::future::Future<Output = Result<(iptv_library::SourcePolicy, bool), StoreError>> {
    owner
        .services()
        .catalog()
        .update_source_policy(id, access, incarnation, edit)
}

pub fn remember_shown(
    owner: &super::Runtime,
    id: SourceId,
) -> impl std::future::Future<Output = Result<(), StoreError>> + use<> {
    owner.services().catalog().set_active_source(id)
}

pub fn rename_source(
    owner: &super::Runtime,
    id: SourceId,
    expected: String,
    name: String,
) -> impl std::future::Future<Output = Result<(), StoreError>> + use<> {
    owner.services().catalog().rename_source(id, expected, name)
}

pub fn delete_source(
    owner: &super::Runtime,
    id: SourceId,
    expected: String,
) -> impl std::future::Future<Output = Result<bool, StoreError>> + use<> {
    owner
        .services()
        .catalog()
        .delete_source(id, expected, owner.parental_snapshot())
}

pub fn edit_guides(
    owner: &super::Runtime,
    id: SourceId,
    expected: String,
    edit: iptv_library::guides::Edit,
) -> impl std::future::Future<Output = Result<bool, StoreError>> + use<> {
    owner
        .services()
        .catalog()
        .edit_guide_sources(id, expected, edit)
}

pub fn set_activity(owner: &super::Runtime, id: SourceId, activity: Option<Activity>) {
    if let Some(activity) = &activity {
        owner
            .imports
            .activity
            .borrow_mut()
            .insert(id, activity.clone());
    } else {
        owner.imports.activity.borrow_mut().remove(&id);
    }
    owner.emit(super::RuntimeEvent::RefreshProgress(id, activity));
}

pub fn set_all(owner: &super::Runtime, all: bool) {
    owner.catalog.set_combined(all);
    owner.emit(super::RuntimeEvent::BrowsingAll(all));
}

pub fn set_shown(owner: &super::Runtime, source: Option<SourceId>) {
    owner.catalog.set_shown_source(source);
    owner.emit(super::RuntimeEvent::ShownSource(source));
}

pub fn save_all(
    owner: &super::Runtime,
    all: bool,
) -> impl std::future::Future<Output = Result<(), StoreError>> + use<> {
    owner.services().catalog().set_all_playlists(all)
}

pub fn collapsed(
    owner: &super::Runtime,
) -> impl std::future::Future<Output = Result<Vec<i64>, StoreError>> + use<> {
    owner.services().catalog().collapsed_playlists()
}

pub fn save_collapsed(
    owner: &super::Runtime,
    collapsed: Vec<i64>,
) -> impl std::future::Future<Output = Result<(), StoreError>> + use<> {
    owner
        .services()
        .catalog()
        .set_collapsed_playlists(collapsed)
}

fn can_schedule(
    owner: &super::Runtime,
    id: SourceId,
    incarnation: &str,
    stored: SourcePolicy,
) -> bool {
    // Pending disable may veto, but a pending enable never independently
    // authorizes a disabled source before save_visibility commits.
    if !stored.enabled || crate::data::is_disable_pending(owner, id, incarnation) {
        return false;
    }
    owner.catalog.library_snapshot().with(|snapshot| {
        snapshot.borrow().as_ref().is_none_or(|snapshot| {
            snapshot
                .playlists
                .iter()
                .any(|p| p.id == id && p.incarnation == incarnation && p.policy.enabled)
        })
    })
}

/// Refresh policy belongs to the application; the host supplies timers and
/// foreground notifications. No device wakeups are requested in the background.
pub fn start_scheduler(owner: &Rc<super::Runtime>) {
    if owner.lifecycle.scheduler_started().replace(true) {
        return;
    }
    let runtime = owner.clone();
    owner.spawn(async move {
        let mut startup = true;
        loop {
            if runtime.lifecycle.foreground().get() {
                let services = runtime.services();
                if let Ok(sources) = services.catalog().refresh_sources().await
                    && services.is_current()
                    && runtime.lifecycle.foreground().get()
                {
                    for source in sources {
                        if !can_schedule(&runtime, source.id, &source.incarnation, source.policy) {
                            continue;
                        }
                        let attempted = runtime
                            .imports
                            .attempts
                            .borrow()
                            .get(&source.id)
                            .copied()
                            .or(source.last_attempt_at);
                        if source
                            .policy
                            .due(crate::time::now_unix(), attempted, startup)
                            && !running(&runtime, source.id)
                        {
                            crate::data::refresh(&runtime, source.id);
                        }
                    }
                    startup = false;
                }
            }
            runtime.delay(std::time::Duration::from_secs(60)).await;
        }
    });
}

pub fn playlists(owner: &super::Runtime) -> Result<Vec<Playlist>, crate::Error> {
    playlists_native(owner).map_err(crate::Error::from)
}

pub fn policy(owner: &super::Runtime, id: SourceId) -> Result<SourcePolicy, crate::Error> {
    policy_native(owner, id).map_err(crate::Error::from)
}

#[cfg(test)]
mod order_tests {
    use super::*;

    fn named(id: i64, name: &str) -> Playlist {
        Playlist {
            incarnation: "generated".into(),
            id: SourceId(id),
            name: name.into(),
            kind: iptv_providers::model::SourceKind::M3u,
            channels: 0,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: None,
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
            policy: Default::default(),
        }
    }

    #[test]
    fn playlist_sort_supports_insertion_name_and_manual_order() {
        let manual = [named(3, "Beta"), named(1, "Zeta"), named(2, "alpha")];
        for (mode, expected) in [
            ("added", [1, 2, 3]),
            ("name", [2, 3, 1]),
            ("manual", [3, 1, 2]),
        ] {
            let mut sorted = manual.clone();
            sort_playlists(&mut sorted, mode);
            assert_eq!(sorted.map(|p| p.id.0), expected, "{mode}");
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod guide_work_supersession;

#[cfg(all(test, feature = "native"))]
mod scheduler_tests {
    use super::*;
    use iptv_providers::SecretUrl;
    use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
    use std::time::Duration;

    fn synthetic(name: &str) -> Source {
        Source {
            name: name.into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(format!(
                    "http://127.0.0.1:9/{}.m3u",
                    name.to_lowercase().replace(' ', "-")
                )),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        }
    }

    struct TrackedExecution {
        workers: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>,
    }

    impl crate::execution::Execution for TrackedExecution {
        fn lane(&self, name: &'static str) -> std::io::Result<Box<dyn crate::execution::Lane>> {
            crate::native::execution::NativeExecution.lane(name)
        }

        fn worker(&self, name: String, body: crate::execution::Job) -> std::io::Result<()> {
            let handle = std::thread::Builder::new().name(name).spawn(body)?;
            self.workers.lock().unwrap().push(handle);
            Ok(())
        }

        fn tasks(&self) -> Box<dyn crate::execution::Tasks> {
            crate::native::execution::NativeExecution.tasks()
        }
    }

    fn run<F: std::future::Future<Output = ()>>(
        f: impl FnOnce(Rc<crate::Runtime>, tokio::sync::watch::Receiver<usize>) -> F,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async {
            let dir = tempfile::tempdir().unwrap();
            let execution = std::sync::Arc::new(TrackedExecution {
                workers: std::sync::Mutex::new(Vec::new()),
            });
            let mut ports = crate::Ports::new(dir.path().to_owned(), |_| {
                Ok(crate::model::DatabaseKey::from_bytes([0x73; 32]))
            });
            ports.execution = execution.clone();
            let owner = Rc::new(crate::Runtime::new(ports));
            let (timer_tx, timer_rx) = tokio::sync::watch::channel(0usize);
            owner.bind_tasks(
                |fut| {
                    tokio::task::spawn_local(fut);
                },
                move |duration| {
                    timer_tx.send_modify(|count| *count += 1);
                    Box::pin(tokio::time::sleep(duration))
                },
            );
            owner.start_services();
            tokio::time::timeout(Duration::from_secs(15), f(owner.clone(), timer_rx))
                .await
                .expect("scheduler test timed out");
            let running_ids: Vec<SourceId> = owner
                .imports
                .imports
                .with(|r| r.borrow().keys().copied().collect());
            for id in running_ids {
                cancel_running(&owner, id);
            }
            owner.drain_services();
            while let Some(handle) = execution.workers.lock().unwrap().pop() {
                handle.join().expect("scheduler worker thread panicked");
            }
        });
    }

    #[test]
    fn start_scheduler_skips_source_disabled_while_refresh_sources_waits() {
        run(async |owner, mut timer_rx| {
            let id = owner
                .services()
                .call(|store| {
                    let id = store.add_source(&synthetic("Synthetic due"))?;
                    store.set_source_policy(
                        id,
                        SourcePolicy {
                            enabled: true,
                            refresh_on_start: true,
                            refresh_seconds: 3600,
                        },
                    )?;
                    Ok(id)
                })
                .await
                .unwrap();
            install(&owner, snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<SourceId>::new()));
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(source, Some(Activity::Running(_))) =
                    event
                {
                    seen.borrow_mut().push(source);
                }
            });

            // Hold the writer so `start_scheduler`'s `refresh_sources().await` parks.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            start_scheduler(&owner);
            while owner.store_queue_stats()[0].pending < 1 {
                tokio::task::yield_now().await;
            }

            // Disable the source in the installed snapshot while refresh_sources() is parked.
            let mut disabled = snapshot(&owner).await.unwrap();
            disabled
                .playlists
                .iter_mut()
                .find(|p| p.id == id)
                .unwrap()
                .policy
                .enabled = false;
            install(&owner, disabled);

            let before = *timer_rx.borrow();
            release.send(()).unwrap();
            blocker.await.unwrap();
            // Wait until the scheduler finishes its iteration and enters `runtime.delay(60s)`.
            timer_rx.wait_for(|&count| count > before).await.unwrap();

            assert!(
                started.borrow().is_empty(),
                "scheduler contacted disabled source {:?} after refresh_sources().await",
                started.borrow()
            );
        });
    }

    #[test]
    fn start_scheduler_skips_refresh_when_backgrounded_while_refresh_sources_waits() {
        run(async |owner, mut timer_rx| {
            let id = owner
                .services()
                .call(|store| {
                    let id = store.add_source(&synthetic("Synthetic fg"))?;
                    store.set_source_policy(
                        id,
                        SourcePolicy {
                            enabled: true,
                            refresh_on_start: true,
                            refresh_seconds: 3600,
                        },
                    )?;
                    Ok(id)
                })
                .await
                .unwrap();
            install(&owner, snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<SourceId>::new()));
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(source, Some(Activity::Running(_))) =
                    event
                {
                    seen.borrow_mut().push(source);
                }
            });

            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            start_scheduler(&owner);
            while owner.store_queue_stats()[0].pending < 1 {
                tokio::task::yield_now().await;
            }

            // App moves to background while refresh_sources() is parked.
            owner.lifecycle.foreground().set(false);

            let before = *timer_rx.borrow();
            release.send(()).unwrap();
            blocker.await.unwrap();
            timer_rx.wait_for(|&count| count > before).await.unwrap();

            assert!(
                started.borrow().is_empty(),
                "scheduler contacted source {id:?} after app moved to background"
            );
        });
    }

    /// Guard (passes on base; prevents regression in snapshot/pending-visibility checks):
    /// a stale enabled snapshot or uncommitted pending enable must never override a
    /// durable SQLite `enabled = false` policy, while an enabled due control still runs.
    #[test]
    fn start_scheduler_respects_durable_disable_and_rejects_uncommitted_pending_enable() {
        run(async |owner, mut timer_rx| {
            let (durable_disabled, pending_enable, active_control) = owner
                .services()
                .call(|store| {
                    let durable_disabled = store.add_source(&synthetic("Synthetic durable off"))?;
                    let pending_enable = store.add_source(&synthetic("Synthetic pending on"))?;
                    let active_control = store.add_source(&synthetic("Synthetic active"))?;
                    let due = SourcePolicy {
                        enabled: true,
                        refresh_on_start: true,
                        refresh_seconds: 3600,
                    };
                    let off = SourcePolicy {
                        enabled: false,
                        refresh_on_start: true,
                        refresh_seconds: 3600,
                    };
                    store.set_source_policy(durable_disabled, off)?;
                    store.set_source_policy(pending_enable, off)?;
                    store.set_source_policy(active_control, due)?;
                    Ok((durable_disabled, pending_enable, active_control))
                })
                .await
                .unwrap();

            // Durable/cache inversion: installed snapshot still claims `durable_disabled`
            // is enabled while SQLite already committed disabled (no pending visibility).
            let mut stale_snapshot = snapshot(&owner).await.unwrap();
            stale_snapshot
                .playlists
                .iter_mut()
                .find(|p| p.id == durable_disabled)
                .unwrap()
                .policy
                .enabled = true;
            install(&owner, stale_snapshot);

            let started = Rc::new(RefCell::new(Vec::<SourceId>::new()));
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(source, Some(Activity::Running(_))) =
                    event
                {
                    seen.borrow_mut().push(source);
                }
            });

            // Hold the writer so `start_scheduler`'s `refresh_sources()` runs BEFORE
            // any visibility write, and queue an uncommitted pending enable on `pending_enable`.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            start_scheduler(&owner);
            while owner.store_queue_stats()[0].pending < 1 {
                tokio::task::yield_now().await;
            }
            // Hold a second writer latch after `refresh_sources()` and before
            // `toggle_playlist_visibility` so the visibility write cannot commit
            // until after our scheduler assertions complete.
            let (entered2, held2) = futures_channel::oneshot::channel();
            let (release2, released2) = std::sync::mpsc::channel();
            let blocker2 = owner.services().call(move |_| {
                let _ = entered2.send(());
                let _ = released2.recv();
                Ok(())
            });
            while owner.store_queue_stats()[0].pending < 2 {
                tokio::task::yield_now().await;
            }
            let enable_fut = crate::data::toggle_playlist_visibility(&owner, pending_enable);

            let before = *timer_rx.borrow();
            release.send(()).unwrap();
            blocker.await.unwrap();
            held2.await.unwrap();
            timer_rx.wait_for(|&count| count > before).await.unwrap();

            {
                let started = started.borrow();
                assert!(
                    !started.contains(&durable_disabled),
                    "stale enabled snapshot must not override durable SQLite disabled state"
                );
                assert!(
                    !started.contains(&pending_enable),
                    "uncommitted pending enable must not authorize a disabled source"
                );
                assert!(
                    started.contains(&active_control),
                    "positive control: enabled due source must start"
                );
            }

            release2.send(()).unwrap();
            blocker2.await.unwrap();
            let _ = enable_fut.await;
        });
    }

    /// Guard (passes on base; prevents regression from snapshot cadence overrides):
    /// durable SQLite cadence (`refresh_on_start: false, refresh_seconds: 0`) stays
    /// authoritative even when the installed snapshot still carries a stale due cadence.
    #[test]
    fn start_scheduler_respects_durable_disabled_cadence_over_stale_due_snapshot() {
        run(async |owner, mut timer_rx| {
            let (durable_no_refresh, active_control) = owner
                .services()
                .call(|store| {
                    let durable_no_refresh =
                        store.add_source(&synthetic("Synthetic durable manual"))?;
                    let active_control =
                        store.add_source(&synthetic("Synthetic active cadence"))?;
                    store.set_source_policy(
                        durable_no_refresh,
                        SourcePolicy {
                            enabled: true,
                            refresh_on_start: false,
                            refresh_seconds: 0,
                        },
                    )?;
                    store.set_source_policy(
                        active_control,
                        SourcePolicy {
                            enabled: true,
                            refresh_on_start: true,
                            refresh_seconds: 3600,
                        },
                    )?;
                    Ok((durable_no_refresh, active_control))
                })
                .await
                .unwrap();

            // Stale snapshot still claims `durable_no_refresh` has an active cadence,
            // while SQLite already committed `refresh_on_start: false, refresh_seconds: 0`.
            let mut stale_snapshot = snapshot(&owner).await.unwrap();
            let row = stale_snapshot
                .playlists
                .iter_mut()
                .find(|p| p.id == durable_no_refresh)
                .unwrap();
            row.policy.refresh_on_start = true;
            row.policy.refresh_seconds = 3600;
            install(&owner, stale_snapshot);

            let started = Rc::new(RefCell::new(Vec::<SourceId>::new()));
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(source, Some(Activity::Running(_))) =
                    event
                {
                    seen.borrow_mut().push(source);
                }
            });

            let before = *timer_rx.borrow();
            start_scheduler(&owner);
            timer_rx.wait_for(|&count| count > before).await.unwrap();

            let started = started.borrow();
            assert!(
                !started.contains(&durable_no_refresh),
                "stale due snapshot must not override durable disabled cadence"
            );
            assert!(
                started.contains(&active_control),
                "positive control: enabled due source must start"
            );
        });
    }

    #[test]
    fn start_scheduler_skips_source_replaced_with_new_incarnation_while_refresh_sources_waits() {
        run(async |owner, mut timer_rx| {
            let id = owner
                .services()
                .call(|store| {
                    let id = store.add_source(&synthetic("Synthetic replaced"))?;
                    store.set_source_policy(
                        id,
                        SourcePolicy {
                            enabled: true,
                            refresh_on_start: true,
                            refresh_seconds: 3600,
                        },
                    )?;
                    Ok(id)
                })
                .await
                .unwrap();
            install(&owner, snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<SourceId>::new()));
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(source, Some(Activity::Running(_))) =
                    event
                {
                    seen.borrow_mut().push(source);
                }
            });

            // Hold the writer so `start_scheduler`'s `refresh_sources().await` parks.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            start_scheduler(&owner);
            while owner.store_queue_stats()[0].pending < 1 {
                tokio::task::yield_now().await;
            }

            // Replace the playlist's incarnation in the installed snapshot while
            // `refresh_sources()` is parked.
            let mut replaced = snapshot(&owner).await.unwrap();
            let row = replaced.playlists.iter_mut().find(|p| p.id == id).unwrap();
            row.incarnation = format!("{}-replaced", row.incarnation);
            install(&owner, replaced);

            let before = *timer_rx.borrow();
            release.send(()).unwrap();
            blocker.await.unwrap();
            timer_rx.wait_for(|&count| count > before).await.unwrap();

            assert!(
                started.borrow().is_empty(),
                "scheduler contacted replaced incarnation for source {id:?}"
            );
        });
    }
}
