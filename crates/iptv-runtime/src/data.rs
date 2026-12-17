//! Real data: imports a source and its EPG off the UI thread, keeps it in
//! the SQLite store, and swaps the guide to the imported schedule.
//!
//! At startup enabled sources are browsed together when several are saved;
//! otherwise the stored source shown last (else the newest) is refreshed.
//! With none, the add-playlist wizard opens on its empty state (`wizard_view`).
//! The wizard adds sources
//! through [`start_import`]. A new source is stored only once its import
//! succeeded, so a failed or canceled attempt leaves nothing behind. The
//! playlists screen switches, refreshes, renames and deletes stored
//! sources through this module. The library prepares imports and persists changes,
//! and this module applies the corresponding guide and browser transitions.
//!
//! A stored source's saved channels and guide are on screen before its
//! refresh reaches the network, and stay when the refresh fails. Its guide
//! is downloaded again only when the refresh policy says so (`stored`).
//! Only the source on screen has guide timers: each shown import starts a
//! new generation, and timers of an older one stop.

mod admission;
pub mod assign;
pub mod combined;
mod progress;
mod refresh_scheduler;
mod schedule_view;
pub use crate::guides;
pub mod library;
pub mod opening;
mod organization;
pub mod pages;
pub mod stored;
pub use crate::wizard_map;

pub use library::{Activity, Playlist, playlists, source_details};
use std::time::Duration;
pub use wizard_map::source_from_draft;

/// The shortest time between two progress reports shown while an import
/// runs. Reports wake the UI themselves (an awaited channel, no polling);
/// a fast local import would otherwise repaint for each.
const PROGRESS_FRAME: Duration = Duration::from_millis(100);
/// Guide checks wait at most this long at a time (a sleeping device can
/// delay timers; an early check finds nothing due and waits again)...
const MAX_WAIT: Duration = Duration::from_secs(6 * 3600);
/// ...and at least this long.
const MIN_WAIT: Duration = Duration::from_secs(60);
/// Let multiple edits to the guide's feeds settle before checking them.
const GUIDE_EDIT_SETTLE: Duration = Duration::from_secs(2);

pub use crate::imports::{ImportGuide, Job, Purpose, Update};

#[cfg(test)]
use crate::Runtime;
#[cfg(test)]
use crate::imports::kept_file_name;
pub(crate) use admission::is_disable_pending;
pub(super) use admission::*;
pub use admission::{
    PlaylistVisibilityError, PlaylistVisibilityOutcome, delete, edit_guides,
    edit_guides_if_current, hide_playlist, next_playlist_after_deletion, order_changed,
    playlist_visibility_rows, refresh, refresh_all, rename, reorder, retry_startup, set_policy,
    set_user_agent, start, switch_to, toggle_playlist_visibility, try_details,
    try_details_if_current, update_policy,
};
#[cfg(feature = "native")]
pub(crate) use admission::{activate_added, activate_after_sync};
#[cfg(test)]
use iptv_core::add_playlist::FailureKind;
#[cfg(test)]
use iptv_providers::model::{Source, SourceConfig};
pub use progress::start_import;
pub(super) use progress::*;
pub(super) use refresh_scheduler::*;
pub use refresh_scheduler::{
    clear_guide, clear_source_guide, clear_source_guide_if_current, refresh_guide_status,
    update_guide_now, update_source_guide,
};
pub(super) use schedule_view::*;
pub use schedule_view::{
    combined_includes, generation, has_multiple_enabled, organization_changed, switch_all,
    toggle_playlist,
};
pub(crate) use schedule_view::{repair_source_shown, show_repair};
#[cfg(test)]
use std::cell::{Cell, RefCell};
#[cfg(test)]
use std::rc::Rc;
#[cfg(all(test, feature = "native"))]
use tokio::sync::mpsc::unbounded_channel;

#[cfg(all(test, feature = "native"))]
mod pipeline_tests;
#[cfg(all(test, feature = "native"))]
mod playlist_lifecycle_tests {
    use super::*;
    use crate::imports::GuideRead;
    use iptv_providers::{SecretUrl, model::M3uSourceConfig};

    #[test]
    fn wizard_import_rejects_unstarted_storage_or_an_unbound_task_host() {
        for start_services in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let owner = Rc::new(Runtime::new(crate::Ports::new(
                directory.path().into(),
                |_| Ok(crate::model::DatabaseKey::from_bytes([0x72; 32])),
            )));
            if start_services {
                owner.start_services();
            }
            let admitted = Rc::new(Cell::new(None));
            let request = admitted.clone();
            let reports = Rc::new(RefCell::new(Vec::new()));
            let sink = reports.clone();
            let (id, epoch) = owner.start_wizard_import(
                Job {
                    source: synthetic("Synthetic unbound import"),
                    epg_url: None,
                    stored: None,
                    purpose: Purpose::Add,
                    edit: false,
                },
                |id, epoch| admitted.set(Some((id, epoch))),
                move |id, update| {
                    assert_eq!(request.get().map(|(admitted, _)| admitted), Some(id));
                    sink.borrow_mut().push(update);
                },
            );
            assert_eq!(admitted.get(), Some((id, epoch)));
            assert!(matches!(
                reports.borrow().as_slice(),
                [Update::Done(Err(failure))] if failure.kind == FailureKind::Unavailable
            ));
            assert!(owner.imports.wizard_import.borrow().is_none());
            if start_services {
                assert!(owner.drain_services());
            }
        }
    }

    fn run(test: impl AsyncFnOnce(Rc<Runtime>)) {
        run_with(|_| {}, test);
    }

    struct TrackedWorkers {
        active: std::sync::Mutex<usize>,
        idle: std::sync::Condvar,
    }

    impl TrackedWorkers {
        fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                active: std::sync::Mutex::new(0),
                idle: std::sync::Condvar::new(),
            })
        }

        fn wait_all(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut active = self.active.lock().unwrap();
            while *active > 0 {
                let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now())
                else {
                    panic!(
                        "tracked execution still has {} active worker(s) at teardown",
                        *active
                    );
                };
                let (guard, _) = self.idle.wait_timeout(active, remaining).unwrap();
                active = guard;
            }
        }
    }

    struct TrackedExecution {
        inner: std::sync::Arc<dyn crate::execution::Execution>,
        workers: std::sync::Arc<TrackedWorkers>,
    }

    impl crate::execution::Execution for TrackedExecution {
        fn lane(&self, name: &'static str) -> std::io::Result<Box<dyn crate::execution::Lane>> {
            self.inner.lane(name)
        }

        fn worker(&self, name: String, job: crate::execution::Job) -> std::io::Result<()> {
            struct Guard(std::sync::Arc<TrackedWorkers>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    let mut active = self.0.active.lock().unwrap();
                    *active -= 1;
                    if *active == 0 {
                        self.0.idle.notify_all();
                    }
                }
            }
            *self.workers.active.lock().unwrap() += 1;
            let guard = Guard(self.workers.clone());
            self.inner.worker(
                name,
                Box::new(move || {
                    let _guard = guard;
                    job();
                }),
            )
        }

        fn tasks(&self) -> Box<dyn crate::execution::Tasks> {
            self.inner.tasks()
        }
    }

    fn run_with(configure: impl FnOnce(&mut crate::Ports), test: impl AsyncFnOnce(Rc<Runtime>)) {
        let directory = tempfile::tempdir().unwrap();
        let mut ports = crate::Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x73; 32]))
        });
        configure(&mut ports);
        let workers = TrackedWorkers::new();
        ports.execution = std::sync::Arc::new(TrackedExecution {
            inner: ports.execution,
            workers: workers.clone(),
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(15), test(owner.clone()))
                .await
                .expect("playlist lifecycle scenario timed out");
        });
        crate::library::reset_imports(&owner);
        assert!(owner.drain_services());
        drop(owner);
        workers.wait_all();
    }

    #[test]
    fn guide_worker_refusal_reports_failure_and_leaves_a_check_owed() {
        use crate::execution::{Execution, Job, Lane, LocalTask, Task, Tasks};
        use crate::native::execution::NativeExecution;

        struct RefusingGuideExecution;
        impl Execution for RefusingGuideExecution {
            fn lane(&self, name: &'static str) -> std::io::Result<Box<dyn Lane>> {
                NativeExecution.lane(name)
            }
            fn worker(&self, name: String, job: Job) -> std::io::Result<()> {
                NativeExecution.worker(name, job)
            }
            fn tasks(&self) -> Box<dyn Tasks> {
                struct Refused;
                impl Tasks for Refused {
                    fn ready(&self) -> bool {
                        false
                    }
                    fn spawn(&self, _: Task) {}
                    fn spawn_blocking(&self, _: Job) {}
                    fn block_on(&self, _: LocalTask<'_>) {}
                    fn delay(&self, _: Duration) -> Task {
                        Box::pin(std::future::ready(()))
                    }
                }
                Box::new(Refused)
            }
        }

        run_with(
            |ports| ports.execution = std::sync::Arc::new(RefusingGuideExecution),
            async |owner| {
                let source = owner
                    .services()
                    .call(|store| {
                        let source = store.add_source(&synthetic("Synthetic guide retry"))?;
                        let feed = crate::guides::user_source(
                            crate::guides::FIRST_USER_FEED,
                            SecretUrl::new("http://127.0.0.1:9/synthetic.xml"),
                            None,
                        );
                        store.set_guide_sources(source, &[feed])?;
                        Ok(source)
                    })
                    .await
                    .unwrap();
                owner.catalog.set_shown_source(Some(source));
                let generation = owner.imports.generation.get();
                let (done, result) = futures_channel::oneshot::channel();
                assert!(start_update(&owner, source, None, true, move |accepted| {
                    let _ = done.send(accepted);
                }));
                assert!(!result.await.unwrap(), "the manual update never ran");
                assert!(owner.has_guide_check(source));

                owner.end_guide_check(source);
                read_guide(&owner, source, generation, GuideRead::Check, None, true).await;
                assert!(owner.has_guide_check(source));
            },
        );
    }

    fn synthetic(name: &str) -> Source {
        Source {
            name: name.to_owned(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/synthetic.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        }
    }

    #[test]
    fn deletion_prunes_the_aggregate_before_its_store_backed_rebuild() {
        use crate::time::now_unix;
        use iptv_epg::GuideStore;
        use iptv_guide::EpgSchedule;
        use iptv_guide::combined::{CombinedSchedule, SourceSchedule};

        run(async |owner| {
            let ids = owner
                .services()
                .call(|store| {
                    Ok([
                        store.add_source(&synthetic("Synthetic alpha"))?,
                        store.add_source(&synthetic("Synthetic beta"))?,
                        store.add_source(&synthetic("Synthetic gamma"))?,
                    ])
                })
                .await
                .unwrap();
            let [alpha, beta, gamma] = ids;
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            crate::library::set_all(&owner, true);
            let now = now_unix();
            let sources = ids
                .into_iter()
                .map(|id| SourceSchedule {
                    id: id.0,
                    name: format!("Synthetic {}", id.0),
                    schedule: Rc::new(EpgSchedule::new(Vec::new(), GuideStore::default(), now)),
                })
                .collect();
            owner.imports.epoch.set(now);
            owner.set_schedule(Rc::new(
                CombinedSchedule::new(sources, now).with_collapsed_sources(vec![alpha.0, beta.0]),
            ));

            delete(&owner, beta).await.unwrap();
            // The spawned rebuild has not run yet. Deletion has already
            // published the surviving sources and kept their expansion state.
            let schedule = owner.schedule();
            let combined = schedule
                .as_any()
                .unwrap()
                .downcast_ref::<CombinedSchedule>()
                .unwrap();
            assert_eq!(
                combined
                    .sources()
                    .iter()
                    .map(|part| part.id)
                    .collect::<Vec<_>>(),
                [alpha.0, gamma.0]
            );
            assert_eq!(combined.collapsed_sources().collect::<Vec<_>>(), [alpha.0]);
        });
    }

    #[test]
    fn deleting_the_shown_source_previews_the_enabled_manual_order_fallback() {
        run(async |owner| {
            let (shown, fallback, hidden) = owner
                .services()
                .call(|store| {
                    let shown = store.add_source(&synthetic("Synthetic shown"))?;
                    let hidden = store.add_source(&synthetic("Synthetic hidden"))?;
                    let fallback = store.add_source(&synthetic("Synthetic fallback"))?;
                    let earlier = store.add_source(&synthetic("Synthetic earlier"))?;
                    store.set_active_source(shown)?;
                    store.set_source_order(&[shown, earlier, fallback, hidden])?;
                    store.set_source_policy(
                        hidden,
                        crate::model::SourcePolicy {
                            enabled: false,
                            ..Default::default()
                        },
                    )?;
                    Ok((shown, fallback, hidden))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            assert_eq!(
                next_playlist_after_deletion(&owner, shown).as_deref(),
                Some("Synthetic fallback")
            );
            assert_eq!(
                next_playlist_after_deletion(&owner, hidden).as_deref(),
                Some("Synthetic shown")
            );
            owner
                .services()
                .call(move |store| {
                    store.delete_source(shown)?;
                    Ok(())
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            assert_eq!(
                crate::library::newest(&owner).unwrap().unwrap().id,
                fallback
            );
        });
    }

    #[test]
    fn reenabled_source_stays_shown_while_the_earlier_hide_reloads() {
        run(async |owner| {
            let shown = owner
                .services()
                .call(|store| store.add_source(&synthetic("Synthetic shown")))
                .await
                .unwrap();
            owner.catalog.set_shown_source(Some(shown));
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());

            // Hold the reader so the checked state from both writes reaches
            // the UI before either can make a playback change.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let reader = owner.services().read(move |_| {
                let _ = entered.send(());
                released
                    .recv_timeout(Duration::from_secs(10))
                    .expect("reader was not released");
                Ok(())
            });
            held.await.unwrap();

            let (updates, mut updated) = unbounded_channel();
            let weak = Rc::downgrade(&owner);
            owner.bind(move |event| {
                if matches!(event, crate::RuntimeEvent::LibraryChanged)
                    && let Some(owner) = weak.upgrade()
                    && let Ok(policy) = library::policy(&owner, shown)
                {
                    let _ = updates.send(policy.enabled);
                }
            });

            let set_visibility = |enabled| {
                let owner = owner.clone();
                tokio::task::spawn_local(async move {
                    update_policy(&owner, shown, move |policy| policy.enabled = enabled).await
                })
            };
            let hide = set_visibility(false);
            assert_eq!(updated.recv().await, Some(false));
            let show = set_visibility(true);
            assert_eq!(updated.recv().await, Some(true));
            release.send(()).unwrap();
            reader.await.unwrap();
            hide.await.unwrap().unwrap();
            show.await.unwrap().unwrap();

            assert_eq!(owner.shown_source(), Some(shown));
            assert!(library::policy(&owner, shown).unwrap().enabled);
        });
    }

    struct TaskProbe {
        first_pending: futures_channel::oneshot::Receiver<()>,
        done: futures_channel::oneshot::Receiver<()>,
    }

    struct ObservedTask {
        task: std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>,
        first_pending: Option<futures_channel::oneshot::Sender<()>>,
        done: Option<futures_channel::oneshot::Sender<()>>,
    }

    impl std::future::Future for ObservedTask {
        type Output = ();

        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            match self.task.as_mut().poll(cx) {
                std::task::Poll::Pending => {
                    if let Some(tx) = self.first_pending.take() {
                        let _ = tx.send(());
                    }
                    std::task::Poll::Pending
                }
                std::task::Poll::Ready(()) => {
                    let _ = self.first_pending.take();
                    if let Some(tx) = self.done.take() {
                        let _ = tx.send(());
                    }
                    std::task::Poll::Ready(())
                }
            }
        }
    }

    fn observe_tasks(owner: &Rc<Runtime>) -> Rc<RefCell<std::collections::VecDeque<TaskProbe>>> {
        let probes = Rc::new(RefCell::new(std::collections::VecDeque::new()));
        let queue = probes.clone();
        owner.bind_tasks(
            move |task| {
                let (pending_tx, first_pending) = futures_channel::oneshot::channel();
                let (done_tx, done) = futures_channel::oneshot::channel();
                queue.borrow_mut().push_back(TaskProbe {
                    first_pending,
                    done,
                });
                drop(tokio::task::spawn_local(ObservedTask {
                    task,
                    first_pending: Some(pending_tx),
                    done: Some(done_tx),
                }));
            },
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        probes
    }

    #[test]
    fn a_stale_busy_refresh_failure_cannot_mark_a_replacement_playlist_failed() {
        run(async |owner| {
            let id = owner
                .services()
                .call(|store| store.add_source(&synthetic("Synthetic original")))
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            let original = crate::library::load(&owner, id).unwrap();
            let (_job, _cancel, report) =
                library::prepare_import(&owner, original, Purpose::Refresh, false);

            // Hold the writer while the Busy failure report queues its status write.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();
            let baseline_pending = owner.store_queue_stats()[0].pending;

            report(Update::Done(Err(
                iptv_core::add_playlist::ImportFailure::new(FailureKind::Busy),
            )));
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::task::yield_now().await;
            }

            // Delete and recreate under the same SourceId before the queued write runs.
            let other = Runtime::new(crate::Ports::new(owner.data_dir().to_owned(), |_| {
                Ok(crate::model::DatabaseKey::from_bytes([0x73; 32]))
            }));
            other.start_services();
            let recreated = other
                .services()
                .call(move |store| {
                    assert!(store.delete_source(id)?);
                    store.add_source(&synthetic("Synthetic replacement"))
                })
                .await
                .unwrap();
            assert_eq!(recreated, id);
            assert!(other.drain_services());

            release.send(()).unwrap();
            blocker.await.unwrap();
            // Drain the writer queue behind the spawned failure task.
            let status = owner
                .services()
                .call(move |store| store.import_status(id))
                .await
                .unwrap();
            assert_eq!(
                status.last_error, None,
                "stale Busy failure stamped the replacement playlist"
            );
        });
    }

    #[test]
    fn a_superseded_switch_to_cannot_run_after_favorites_flush() {
        run(async |owner| {
            let (alpha, beta, gamma) = owner
                .services()
                .call(|store| {
                    Ok((
                        store.add_source(&synthetic("Synthetic alpha"))?,
                        store.add_source(&synthetic("Synthetic beta"))?,
                        store.add_source(&synthetic("Synthetic gamma"))?,
                    ))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            owner.catalog.set_shown_source(Some(alpha));

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let (gamma_tx, mut gamma_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) =
                    event
                {
                    seen.borrow_mut().push(id);
                    if id == gamma {
                        let _ = gamma_tx.send(true);
                    }
                }
            });

            // Hold the store writer lane, then enqueue a favorites write so the
            // favorites writer thread blocks on the store writer and holds
            // subsequent `favorites::flush` barriers until `release`.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            let baseline_pending = owner.store_queue_stats()[0].pending;
            crate::favorites::watch_time(&owner, alpha, "synthetic-ch-1".into(), 1_000);
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            let probes = observe_tasks(&owner);

            // Queue switch_to(beta) while favorites::flush is genuinely blocked,
            // wait for its first Pending, then supersede it with switch_to(gamma).
            switch_to(&owner, beta);
            let beta_probe = probes.borrow_mut().pop_front().unwrap();
            beta_probe.first_pending.await.unwrap();

            switch_to(&owner, gamma);
            let gamma_probe = probes.borrow_mut().pop_front().unwrap();
            gamma_probe.first_pending.await.unwrap();

            release.send(()).unwrap();
            blocker.await.unwrap();
            beta_probe.done.await.unwrap();
            gamma_probe.done.await.unwrap();
            gamma_rx.wait_for(|&seen| seen).await.unwrap();
            assert!(
                !started.borrow().contains(&beta),
                "superseded switch_to(beta) started an import after switch_to(gamma)"
            );
            assert!(
                started.borrow().contains(&gamma),
                "newer switch_to(gamma) must start"
            );
        });
    }

    // Startup, Switch and Combined emit the same Running event as a scheduled refresh.
    // Isolate the imports these tests observe from the foreground scheduler.
    fn without_scheduled_refresh() -> crate::model::SourcePolicy {
        crate::model::SourcePolicy {
            enabled: true,
            refresh_on_start: false,
            refresh_seconds: 0,
        }
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn an_overlapping_retry_startup_fences_combined_startup_across_save_all() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    store.set_source_policy(beta, without_scheduled_refresh())?;
                    store.set_all_playlists(true)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let (both_tx, mut both_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) =
                    event
                {
                    let mut list = seen.borrow_mut();
                    list.push(id);
                    if list.contains(&alpha) && list.contains(&beta) {
                        let _ = both_tx.send(true);
                    }
                }
            });

            // Diverge `switch_committed` from `startup_generation` (as after a prior user switch).
            let _prior_user_switch = note_switch_committed(&owner);
            let first_startup = owner
                .imports
                .startup_generation
                .get()
                .wrapping_add(1)
                .max(1);
            owner.imports.startup_generation.set(first_startup);
            let first_committed = note_switch_committed(&owner);
            assert_ne!(
                first_startup, first_committed,
                "test must exercise diverged startup_generation and switch_committed"
            );

            // Hold the writer so `start_combined` -> `save_all(true)` suspends.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            let probes = observe_tasks(&owner);

            // First startup enters `start_combined` and parks on `save_all(true)`.
            start_combined(&owner, owner.services(), first_startup, first_committed);
            let first_combined = probes.borrow_mut().pop_front().unwrap();
            first_combined.first_pending.await.unwrap();

            // A newer startup retry begins while the first combined startup is still parked.
            let present_hold = crate::boundary_delay::hold_next("startup_library", "present");
            retry_startup(&owner);
            assert_ne!(
                owner.imports.startup_generation.get(),
                owner.imports.switch_ticket.get(),
                "retry_startup must preserve diverged startup_generation and switch_ticket"
            );

            release.send(()).unwrap();
            blocker.await.unwrap();
            first_combined.done.await.unwrap();
            while !present_hold.is_entered() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            // Persisted combined mode stays intact for the newer retry_startup.
            let saved = owner
                .services()
                .call(|store| store.all_playlists())
                .await
                .unwrap();
            assert!(
                saved,
                "retry_startup must keep persisted all_playlists=true"
            );

            assert!(
                !combined::active(&owner),
                "stale combined startup activated combined mode while retry_startup was in flight"
            );
            assert!(
                started.borrow().is_empty(),
                "stale combined startup launched imports ({:?}) for {alpha:?}/{beta:?} while retry_startup was in flight",
                started.borrow()
            );

            // Releasing the newer retry_startup completes combined activation cleanly.
            drop(present_hold);
            both_rx.wait_for(|&ready| ready).await.unwrap();
            assert!(combined::active(&owner));
        });
    }

    #[test]
    fn a_second_switch_all_during_early_resume_keeps_combined_activation_alive() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.set_all_playlists(true)?;
                    store.set_combined_last_channel(&iptv_guide::combined::qualified_key(
                        alpha.0,
                        "synthetic-ch-1",
                    ))?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (both_tx, mut both_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { done, .. } => {
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    let mut list = seen.borrow_mut();
                    list.push(id);
                    if list.contains(&alpha) && list.contains(&beta) {
                        let _ = both_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            let startup_ticket = owner
                .imports
                .startup_generation
                .get()
                .wrapping_add(1)
                .max(1);
            owner.imports.startup_generation.set(startup_ticket);
            let committed_ticket = note_switch_committed(&owner);
            start_combined(&owner, owner.services(), startup_ticket, committed_ticket);
            let first_combined = probes.borrow_mut().pop_front().unwrap();

            resume_rx.wait_for(|&seen| seen).await.unwrap();
            assert!(
                combined::active(&owner),
                "combined mode is active while EarlyResume is held"
            );

            // A second `switch_all` arrives while the sole combined activation awaits EarlyResume.
            switch_all(&owner);
            let second_switch_all = probes.borrow_mut().pop_front().unwrap();
            second_switch_all.done.await.unwrap();

            // Release EarlyResume and confirm the in-flight combined activation finishes.
            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            first_combined.done.await.unwrap();
            both_rx.wait_for(|&ready| ready).await.unwrap();

            assert!(combined::active(&owner));
            assert!(started.borrow().contains(&alpha));
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn switch_to_already_shown_reconciles_persisted_all_playlists_against_held_save_all() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    let mut policy = store.source_policy(beta)?;
                    policy.enabled = false;
                    store.set_source_policy(beta, policy)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            owner.catalog.set_shown_source(Some(alpha));
            remember_single(
                &owner,
                alpha,
                Rc::new(iptv_guide::EpgSchedule::new(
                    Vec::new(),
                    iptv_epg::GuideStore::default(),
                    crate::time::now_unix(),
                )),
            );
            assert!(!library::policy(&owner, beta).unwrap().enabled);

            // Hold the store writer so `switch_all` parks on `save_all(true)`.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            let probes = observe_tasks(&owner);

            let baseline_pending = owner.store_queue_stats()[0].pending;
            switch_all(&owner);
            let switch_all_probe = probes.borrow_mut().pop_front().unwrap();
            switch_all_probe.first_pending.await.unwrap();
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            // User chooses `alpha`, which is already shown in single mode.
            switch_to(&owner, alpha);
            let switch_to_probe = probes.borrow_mut().pop_front().unwrap();
            switch_to_probe.done.await.unwrap();

            release.send(()).unwrap();
            blocker.await.unwrap();
            switch_all_probe.done.await.unwrap();

            // Drain any follow-up `save_all(false)` queued on the FIFO store writer.
            let persisted_all = owner
                .services()
                .call(|store| store.all_playlists())
                .await
                .unwrap();
            assert!(
                !persisted_all,
                "stale save_all(true) must not leave all_playlists=true on disk after switch_to(alpha)"
            );
            assert!(!combined::active(&owner));
            assert_eq!(owner.shown_source(), Some(alpha));
        });
    }

    #[test]
    fn a_user_switch_during_single_startup_early_resume_fences_startup_import() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    let mut policy = without_scheduled_refresh();
                    policy.enabled = false;
                    store.set_source_policy(beta, policy)?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (beta_tx, mut beta_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { source, done, .. } => {
                    assert_eq!(source.id, alpha);
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    seen.borrow_mut().push(id);
                    if id == beta {
                        let _ = beta_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            start(&owner);
            let startup_probe = probes.borrow_mut().pop_front().unwrap();
            resume_rx.wait_for(|&seen| seen).await.unwrap();

            // Re-enable `beta` and switch to it while single startup awaits `opening::begin`.
            update_policy(&owner, beta, |policy| policy.enabled = true)
                .await
                .unwrap();
            switch_to(&owner, beta);
            beta_rx.wait_for(|&seen| seen).await.unwrap();

            // Release `opening::begin` after the switch to beta has committed.
            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            startup_probe.done.await.unwrap();

            assert!(
                !started.borrow().contains(&alpha),
                "stale single startup launched import for alpha after switch_to(beta)"
            );
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn switch_to_same_source_during_single_startup_early_resume_still_imports_it() {
        run(async |owner| {
            let alpha = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok(alpha)
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (alpha_tx, mut alpha_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { source, done, .. } => {
                    assert_eq!(source.id, alpha);
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    seen.borrow_mut().push(id);
                    if id == alpha {
                        let _ = alpha_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            start(&owner);
            let startup_probe = probes.borrow_mut().pop_front().unwrap();
            resume_rx.wait_for(|&seen| seen).await.unwrap();
            assert_eq!(owner.shown_source(), Some(alpha));
            assert!(combined::single(&owner).is_none());

            // Switching to `alpha` while its empty startup shell awaits EarlyResume
            // must still launch its import instead of stranding an empty shell.
            switch_to(&owner, alpha);
            alpha_rx.wait_for(|&seen| seen).await.unwrap();

            // Releasing EarlyResume must not start a duplicate startup import.
            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            startup_probe.done.await.unwrap();

            assert_eq!(
                started.borrow().iter().filter(|&&id| id == alpha).count(),
                1,
                "alpha must be imported exactly once (not stranded or duplicated): {:?}",
                started.borrow()
            );
        });
    }

    #[test]
    fn retry_startup_during_combined_early_resume_restarts_combined_imports() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    store.set_source_policy(beta, without_scheduled_refresh())?;
                    store.set_all_playlists(true)?;
                    store.set_combined_last_channel(&iptv_guide::combined::qualified_key(
                        alpha.0,
                        "synthetic-ch-1",
                    ))?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resumes = Rc::new(RefCell::new(
                Vec::<futures_channel::oneshot::Sender<bool>>::new(),
            ));
            let (resume_count_tx, mut resume_count_rx) = tokio::sync::watch::channel(0usize);
            let (both_tx, mut both_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let holds = resumes.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { done, .. } => {
                    let mut list = holds.borrow_mut();
                    list.push(done);
                    let _ = resume_count_tx.send(list.len());
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    let mut list = seen.borrow_mut();
                    list.push(id);
                    if list.contains(&alpha) && list.contains(&beta) {
                        let _ = both_tx.send(true);
                    }
                }
                _ => {}
            });

            start(&owner);
            resume_count_rx.wait_for(|&count| count >= 1).await.unwrap();
            assert!(combined::active(&owner));

            // Retry startup while the first combined activation is parked in EarlyResume.
            retry_startup(&owner);
            resume_count_rx.wait_for(|&count| count >= 2).await.unwrap();

            // Release the stale EarlyResume first: it must NOT launch imports.
            let first_done = resumes.borrow_mut().remove(0);
            let _ = first_done.send(false);
            let second_done = resumes.borrow_mut().remove(0);
            let _ = second_done.send(false);

            both_rx.wait_for(|&ready| ready).await.unwrap();
            assert!(combined::active(&owner));
            assert!(started.borrow().contains(&alpha));
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn invalid_switch_to_during_early_resume_does_not_strand_startup() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    let mut policy = without_scheduled_refresh();
                    policy.enabled = false;
                    store.set_source_policy(beta, policy)?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (alpha_tx, mut alpha_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { source, done, .. } => {
                    assert_eq!(source.id, alpha);
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    seen.borrow_mut().push(id);
                    if id == alpha {
                        let _ = alpha_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            start(&owner);
            let startup_probe = probes.borrow_mut().pop_front().unwrap();
            resume_rx.wait_for(|&seen| seen).await.unwrap();

            // Disabled and missing switch_to requests during EarlyResume must not
            // invalidate the active single startup transition.
            switch_to(&owner, beta);
            switch_to(&owner, crate::model::SourceId(999_999));

            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            startup_probe.done.await.unwrap();
            alpha_rx.wait_for(|&seen| seen).await.unwrap();
            assert!(started.borrow().contains(&alpha));
            assert!(!started.borrow().contains(&beta));
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn switch_back_to_loaded_alpha_revokes_in_flight_beta_switch_publication() {
        run(async |owner| {
            let parsed = iptv_providers::m3u::parse_m3u(
                "#EXTM3U\n#EXTINF:-1 tvg-id=\"beta-1\" group-title=\"News\",Synthetic Beta One\nhttps://example.test/beta.ts\n",
            );
            let (alpha, beta) = owner
                .services()
                .call(move |store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.replace_catalog(
                        beta,
                        &parsed.groups,
                        &parsed.channels.items,
                        &[],
                        &[],
                    )?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            owner.catalog.set_shown_source(Some(alpha));
            remember_single(
                &owner,
                alpha,
                Rc::new(iptv_guide::EpgSchedule::new(
                    Vec::new(),
                    iptv_epg::GuideStore::default(),
                    crate::time::now_unix(),
                )),
            );
            // Keep an active import registered for Alpha so `library::running(owner, alpha)`
            // stays true across `switch_to(beta)` -> `leave_combined`.
            let alpha_stored = crate::library::load(&owner, alpha).unwrap();
            let (_alpha_job, _alpha_cancel, _alpha_report) =
                library::prepare_import(&owner, alpha_stored, Purpose::Refresh, false);
            assert!(crate::library::running(&owner, alpha));

            // Hold Beta's stored opening after Beta claims the publication generation.
            let beta_hold =
                crate::boundary_delay::hold_next("stored_opening_source", &beta.0.to_string());
            let probes = observe_tasks(&owner);

            switch_to(&owner, beta);
            while !beta_hold.is_entered() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let beta_tasks: Vec<_> = probes.borrow_mut().drain(..).collect();
            let beta_finished = owner.pending_import_completion(beta).unwrap();
            assert_eq!(owner.shown_source(), Some(alpha));

            // User switches back to already-loaded Alpha while Beta is held before showing.
            switch_to(&owner, alpha);
            let alpha_probe = probes.borrow_mut().pop_front().unwrap();
            alpha_probe.done.await.unwrap();

            // Releasing Beta's held stored opening must NOT overwrite Alpha on screen.
            beta_hold.release();
            beta_finished.await;
            for task in beta_tasks {
                let _ = task.done.await;
            }

            assert_eq!(
                owner.shown_source(),
                Some(alpha),
                "superseded Beta switch published over Alpha after switch_to(Alpha)"
            );
        });
    }

    #[test]
    fn switch_all_across_held_save_all_supersedes_late_single_startup_import() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    let mut policy = without_scheduled_refresh();
                    policy.enabled = false;
                    store.set_source_policy(beta, policy)?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (both_tx, mut both_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { source, done, .. } => {
                    assert_eq!(source.id, alpha);
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    let mut list = seen.borrow_mut();
                    list.push(id);
                    if list.contains(&alpha) && list.contains(&beta) {
                        let _ = both_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            start(&owner);
            let startup_probe = probes.borrow_mut().pop_front().unwrap();
            resume_rx.wait_for(|&seen| seen).await.unwrap();

            // Re-enable Beta so two sources are enabled.
            update_policy(&owner, beta, |policy| policy.enabled = true)
                .await
                .unwrap();

            // Hold the store writer, call switch_all, and wait until save_all(true) is queued.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            probes.borrow_mut().clear();
            let baseline_pending = owner.store_queue_stats()[0].pending;
            switch_all(&owner);
            let switch_all_probe = probes.borrow_mut().pop_front().unwrap();
            switch_all_probe.first_pending.await.unwrap();
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            // Release Alpha's EarlyResume FIRST: late Startup launches Alpha and bumps generation.
            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            startup_probe.done.await.unwrap();

            // Release the writer: still-current switch_all must supersede late Startup and stay all=true.
            release.send(()).unwrap();
            blocker.await.unwrap();
            switch_all_probe.done.await.unwrap();

            both_rx.wait_for(|&ready| ready).await.unwrap();
            let persisted_all = owner
                .services()
                .call(|store| store.all_playlists())
                .await
                .unwrap();
            assert!(
                combined::active(&owner),
                "still-current switch_all must activate combined mode after late Startup import"
            );
            assert!(
                persisted_all,
                "still-current switch_all must keep all_playlists=true on disk"
            );
            assert!(started.borrow().contains(&alpha));
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn failed_switch_to_during_combined_startup_save_all_does_not_strand_combined_startup() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.set_all_playlists(true)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let (beta_tx, mut beta_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) =
                    event
                {
                    seen.borrow_mut().push(id);
                    if id == beta {
                        let _ = beta_tx.send(true);
                    }
                }
            });

            // Hold the store writer so `start_combined` parks on `save_all(true)`.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            let probes = observe_tasks(&owner);
            let startup_ticket = owner
                .imports
                .startup_generation
                .get()
                .wrapping_add(1)
                .max(1);
            owner.imports.startup_generation.set(startup_ticket);
            let committed_ticket = note_switch_committed(&owner);
            let baseline_pending = owner.store_queue_stats()[0].pending;
            start_combined(&owner, owner.services(), startup_ticket, committed_ticket);
            let combined_probe = probes.borrow_mut().pop_front().unwrap();
            combined_probe.first_pending.await.unwrap();
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            // Enqueue a favorites write behind the writer so `switch_to(alpha)` parks
            // in `favorites::flush`, then replace `alpha` in the library snapshot so
            // `switch_to(alpha)` aborts after flush without committing.
            let after_save_all = owner.store_queue_stats()[0].pending;
            crate::favorites::watch_time(&owner, alpha, "synthetic-ch-1".into(), 1_000);
            while owner.store_queue_stats()[0].pending <= after_save_all {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            switch_to(&owner, alpha);
            let switch_to_probe = probes.borrow_mut().pop_front().unwrap();
            switch_to_probe.first_pending.await.unwrap();

            // Simulate `alpha` being removed from the installed library before `switch_to` commits.
            let mut snapshot = owner
                .catalog
                .library_snapshot()
                .with(|s| s.borrow().clone())
                .unwrap();
            snapshot.playlists.retain(|p| p.id != alpha);
            snapshot.details.remove(&alpha);
            crate::library::install(&owner, snapshot);

            release.send(()).unwrap();
            blocker.await.unwrap();
            switch_to_probe.done.await.unwrap();
            combined_probe.done.await.unwrap();

            let persisted_all = owner
                .services()
                .call(|store| store.all_playlists())
                .await
                .unwrap();
            assert!(
                combined::active(&owner),
                "aborted switch_to(alpha) must not strand combined startup"
            );
            assert!(
                persisted_all,
                "aborted switch_to(alpha) must not overwrite persisted all_playlists=true with false"
            );
            beta_rx.wait_for(|&seen| seen).await.unwrap();
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn hiding_shown_source_during_single_startup_early_resume_fences_stale_startup_import() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    store.set_source_policy(alpha, without_scheduled_refresh())?;
                    let mut policy = without_scheduled_refresh();
                    policy.enabled = false;
                    store.set_source_policy(beta, policy)?;
                    store.set_active_source(alpha)?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let resume_done = Rc::new(RefCell::new(None::<futures_channel::oneshot::Sender<bool>>));
            let (resume_tx, mut resume_rx) = tokio::sync::watch::channel(false);
            let (beta_tx, mut beta_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            let hold = resume_done.clone();
            owner.bind(move |event| match event {
                crate::RuntimeEvent::EarlyResume { source, done, .. } => {
                    assert_eq!(source.id, alpha);
                    *hold.borrow_mut() = Some(done);
                    let _ = resume_tx.send(true);
                }
                crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) => {
                    seen.borrow_mut().push(id);
                    if id == beta {
                        let _ = beta_tx.send(true);
                    }
                }
                _ => {}
            });

            let probes = observe_tasks(&owner);
            start(&owner);
            let startup_probe = probes.borrow_mut().pop_front().unwrap();
            resume_rx.wait_for(|&seen| seen).await.unwrap();

            // Enable `beta`, then hide `alpha` so `apply_visibility` runs `Purpose::Switch` to `beta`.
            update_policy(&owner, beta, |policy| policy.enabled = true)
                .await
                .unwrap();
            update_policy(&owner, alpha, |policy| policy.enabled = false)
                .await
                .unwrap();
            beta_rx.wait_for(|&seen| seen).await.unwrap();

            // Releasing `alpha`'s stale EarlyResume must NOT start an import for hidden `alpha`.
            let _ = resume_done.borrow_mut().take().unwrap().send(false);
            startup_probe.done.await.unwrap();

            assert!(
                !started.borrow().contains(&alpha),
                "stale single startup launched import for hidden alpha after apply_visibility switched to beta"
            );
            assert!(started.borrow().contains(&beta));
        });
    }

    #[test]
    fn join_after_add_at_save_all_does_not_retire_newer_switch_to() {
        run(async |owner| {
            let (alpha, beta) = owner
                .services()
                .call(|store| {
                    let alpha = store.add_source(&synthetic("Synthetic alpha"))?;
                    let beta = store.add_source(&synthetic("Synthetic beta"))?;
                    store.set_all_playlists(false)?;
                    Ok((alpha, beta))
                })
                .await
                .unwrap();
            crate::library::install(&owner, crate::library::snapshot(&owner).await.unwrap());
            owner.catalog.set_shown_source(Some(beta));
            remember_single(
                &owner,
                beta,
                Rc::new(iptv_guide::EpgSchedule::new(
                    Vec::new(),
                    iptv_epg::GuideStore::default(),
                    crate::time::now_unix(),
                )),
            );

            let started = Rc::new(RefCell::new(Vec::<crate::model::SourceId>::new()));
            let (alpha_tx, mut alpha_rx) = tokio::sync::watch::channel(false);
            let seen = started.clone();
            owner.bind(move |event| {
                if let crate::RuntimeEvent::RefreshProgress(id, Some(Activity::Running(None))) =
                    event
                {
                    seen.borrow_mut().push(id);
                    if id == alpha {
                        let _ = alpha_tx.send(true);
                    }
                }
            });

            // Hold the store writer so `join_after_add` parks at `save_all(true)`.
            let (entered, held) = futures_channel::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let blocker = owner.services().call(move |_| {
                let _ = entered.send(());
                let _ = released.recv();
                Ok(())
            });
            held.await.unwrap();

            let probes = observe_tasks(&owner);
            let generation = owner.imports.generation.get();
            let baseline_pending = owner.store_queue_stats()[0].pending;
            join_after_add(&owner, beta, generation, None);
            let join_probe = probes.borrow_mut().pop_front().unwrap();
            join_probe.first_pending.await.unwrap();
            while owner.store_queue_stats()[0].pending <= baseline_pending {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            // Enqueue a favorites write behind the writer (capturing baseline BEFORE
            // watch_time), then issue a newer explicit `switch_to(alpha)` that waits in flush.
            let after_save_all = owner.store_queue_stats()[0].pending;
            crate::favorites::watch_time(&owner, beta, "synthetic-ch-1".into(), 1_000);
            while owner.store_queue_stats()[0].pending <= after_save_all {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            switch_to(&owner, alpha);
            let switch_probe = probes.borrow_mut().pop_front().unwrap();
            switch_probe.first_pending.await.unwrap();

            release.send(()).unwrap();
            blocker.await.unwrap();
            join_probe.done.await.unwrap();
            switch_probe.done.await.unwrap();

            assert!(
                !combined::active(&owner),
                "newer explicit switch_to(alpha) must leave combined mode after join_after_add"
            );
            alpha_rx.wait_for(|&seen| seen).await.unwrap();
            assert!(
                started.borrow().contains(&alpha),
                "older join_after_add must not retire newer explicit switch_to(alpha)"
            );
        });
    }
}

#[cfg(test)]
mod kept_file_tests {
    use super::kept_file_name;

    #[test]
    fn kept_playlist_names_are_portable() {
        assert_eq!(kept_file_name("my list (1).m3u"), "my_list__1_.m3u");
        assert_eq!(kept_file_name("..hidden.m3u"), "hidden.m3u");
        assert_eq!(kept_file_name("list."), "list");
        assert_eq!(kept_file_name("///"), "___");
        assert_eq!(kept_file_name(""), "playlist.m3u");
        for reserved in ["con.m3u", "NUL", "com1.m3u8", "Lpt9.txt"] {
            let kept = kept_file_name(reserved);
            assert_eq!(kept, format!("playlist-{reserved}"));
            assert!(
                iptv_import::backup_manifest::portable_component(&kept),
                "{kept}"
            );
        }
    }
}
