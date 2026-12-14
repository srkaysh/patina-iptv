// The browser's `std::fs` is a stub whose `File` has no destructor; the
// file paths that drop one early only fail there.
#![cfg_attr(target_family = "wasm", allow(clippy::drop_non_drop))]
//! Application-owned state and events. This module has no UI toolkit imports.
//!
//! The supported query/inspection/repair facade is specified in
//! `docs/architecture/service-contract.md`; other public helpers remain
//! experimental.
//!
//! A [`Runtime`] is one application owner. Everything it owns (its store
//! connections, file writer, network executor, refresh pool, settings and
//! platform ports) is reached through the handle the caller passes; nothing
//! in this crate looks an owner up through a thread-local or a process-wide
//! registry. The shell keeps the one handle and passes it in. A native host may
//! explicitly share recording execution across UI engine lifetimes for the same
//! locked storage root; UI services and transient playback remain owner-scoped.
//!
//! Native library snapshots and store jobs are implementation details. External
//! callers use named commands and portable values instead:
//!
//! ```compile_fail
//! use iptv_runtime::library::Snapshot;
//! ```
//!
//! Stored feed configurations likewise stay behind the runtime boundary:
//!
//! ```compile_fail
//! use iptv_runtime::stored::plan_with;
//! ```
//!
//! ```compile_fail
//! use iptv_runtime::stored::configs_from_sources;
//! ```
//!
//! Runtime failures cannot be converted back into storage errors by consumers.
//!
//! ```compile_fail
//! fn convert(error: iptv_runtime::Error) -> iptv_store_sqlite::StoreError {
//!     error.into()
//! }
//! ```
//!
//! The runtime does not dereference to an internal state owner.
//!
//! ```compile_fail
//! fn requires_deref<T: std::ops::Deref>() {}
//! requires_deref::<iptv_runtime::Runtime>();
//! ```
pub mod build_config;
pub mod cast;
pub mod data;
mod error;
mod events;
pub mod guide_repair;
pub mod inspection;
mod operations;
pub mod parental;
#[cfg(feature = "native")]
pub mod recordings;
#[cfg(not(feature = "native"))]
#[path = "recordings_unavailable.rs"]
pub mod recordings;
pub mod sports;
pub mod sync;
pub mod vod;
pub use error::Error;
pub use favorites::FavoriteRemoval;
pub use model::StoreQueueStats;
pub use operations::ExternalPlaybackAuthorization;
pub use search::SearchHistoryFailure;
#[cfg(feature = "test-support")]
pub mod boundary_delay;
#[cfg(feature = "test-support")]
mod testing;
#[cfg(feature = "test-support")]
pub use testing::TestGate;

/// Shell observations needed to prioritize reads and avoid replacing active playback.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BrowserState {
    pub focused_key: Option<String>,
    pub playing: bool,
}

mod catalog;
mod guide_checks;
mod import_state;
mod lifecycle;
mod organization;

pub use guide_checks::GuideWork;
pub(crate) mod state;
pub use events::ScheduleCause;

/// Application results, including the verified Sports kickoff payload, sent to the shell.
pub type RuntimeEvent = events::RuntimeEvent<sports::Kickoff>;

use iptv_core::guide::Schedule;
use iptv_epg::GuideStore;
use std::{cell::RefCell, rc::Rc};

use iptv_guide::EpgSchedule;
use iptv_import::CancelToken;
use iptv_library::SourceId;
use state::{ImportWork, LibrarySnapshot, SingleSchedule, StatusSnapshot};
use std::cell::Cell;
use std::rc::Weak;

#[derive(Default)]
pub struct Slot<T>(T);
impl<T> Slot<T> {
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.0)
    }
}
impl<T> std::ops::Deref for Slot<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// A source's turn on screen ([`Runtime::show_turn`]), until dropped.
pub struct ShowTurn(#[allow(dead_code)] futures_channel::oneshot::Sender<()>);

pub type LocalTask = std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>;
struct TaskHost {
    spawn: Box<dyn Fn(LocalTask)>,
    delay: Box<dyn Fn(std::time::Duration) -> LocalTask>,
}

#[derive(Default)]
struct TaskBinding(RefCell<Option<Rc<TaskHost>>>);
impl TaskBinding {
    fn bind(
        &self,
        spawn: impl Fn(LocalTask) + 'static,
        delay: impl Fn(std::time::Duration) -> LocalTask + 'static,
    ) {
        self.0.replace(Some(Rc::new(TaskHost {
            spawn: Box::new(spawn),
            delay: Box::new(delay),
        })));
    }

    fn host(&self) -> Option<Rc<TaskHost>> {
        self.0.borrow().clone()
    }

    fn has_tasks(&self) -> bool {
        self.0.borrow().is_some()
    }

    fn try_spawn(&self, task: LocalTask) -> bool {
        let Some(host) = self.host() else {
            return false;
        };
        (host.spawn)(task);
        true
    }

    fn delay(&self, duration: std::time::Duration) -> LocalTask {
        match self.host() {
            Some(host) => (host.delay)(duration),
            None => Box::pin(std::future::pending()),
        }
    }
}

type EventSink = Rc<dyn Fn(RuntimeEvent)>;
type BrowserObserver = Rc<dyn Fn() -> BrowserState>;
type PageWaiters = RefCell<Vec<data::pages::Waiter>>;
type Resolves = RefCell<std::collections::HashMap<playback::StreamPurpose, (u64, CancelToken)>>;
pub struct Runtime {
    cast: cast::State,
    parental: RefCell<parental::State>,
    recordings: recordings::OwnerState,
    vod: std::sync::Arc<vod::State>,
    repairs: RefCell<guide_repair::State>,
    store: std::sync::Arc<store_service::Service>,
    inspection: inspection::Vault,
    settings: settings::State,
    backup: backup::State,
    search: search::State,
    organization: organization::State,
    catalog: catalog::State,
    imports: import_state::State,
    lifecycle: lifecycle::State,
}

impl Runtime {
    /// A new owner with its own services. Constructing one starts no thread
    /// and touches no other owner: its store opens on first use, after
    /// [`Runtime::start_services`].
    pub fn new(ports: Ports) -> Self {
        let recordings = recordings::host::acquire(&ports);
        let entropy = ports.entropy;
        let store = store_service::Service::shared(ports);
        #[cfg(feature = "test-support")]
        let guide_checks = guide_checks::GuideChecks::mirrored(store.guide_checks.clone());
        #[cfg(not(feature = "test-support"))]
        let guide_checks = guide_checks::GuideChecks::default();
        // This placeholder has no listings, so it needs no host clock.
        let schedule = Rc::new(EpgSchedule::new(Vec::new(), GuideStore::default(), 0));
        Self {
            cast: cast::State::default(),
            parental: RefCell::default(),
            recordings: recordings::OwnerState::new(recordings),
            vod: Default::default(),
            repairs: RefCell::default(),
            store,
            inspection: inspection::Vault::new(entropy),
            settings: settings::State::default(),
            backup: backup::State::default(),
            search: search::State::default(),
            organization: organization::State::new(favorites::State::with_catalog(&*schedule)),
            catalog: catalog::State::new(schedule),
            imports: import_state::State::new(guide_checks),
            lifecycle: lifecycle::State::default(),
        }
    }
}

impl Runtime {
    fn sports_state(&self) -> &sports::State {
        self.catalog.sports()
    }

    /// Private storage captured when this owner was constructed.
    pub fn data_dir(&self) -> &std::path::Path {
        self.store.directory()
    }

    /// This owner's services for work accepted now (see
    /// [`store_service::Services`]): what a worker carries instead of
    /// looking an owner up.
    pub(crate) fn services(&self) -> store_service::Services {
        self.store.accept()
    }

    pub fn bind_tasks(
        &self,
        spawn: impl Fn(LocalTask) + 'static,
        delay: impl Fn(std::time::Duration) -> LocalTask + 'static,
    ) {
        self.lifecycle.tasks().bind(spawn, delay);
    }
    /// Runs `task` on the host's local executor. The task holds its owner
    /// itself: it names no other one, whichever owner the host polls it under.
    pub(crate) fn spawn(&self, task: impl std::future::Future<Output = ()> + 'static) {
        if !self.lifecycle.tasks().try_spawn(Box::pin(task)) {
            log::error!("runtime task rejected because no task host is available");
        }
    }

    pub(crate) fn has_tasks(&self) -> bool {
        self.lifecycle.tasks().has_tasks()
    }

    pub(crate) fn try_spawn(&self, task: impl std::future::Future<Output = ()> + 'static) -> bool {
        self.lifecycle.tasks().try_spawn(Box::pin(task))
    }
    pub(crate) fn delay(
        &self,
        duration: std::time::Duration,
    ) -> impl std::future::Future<Output = ()> + use<> {
        self.lifecycle.tasks().delay(duration)
    }
    pub fn flush_files(&self, limit: std::time::Duration) -> bool {
        self.store.files().flush(limit)
    }
    /// A handle a host callback may use off the application thread (Android
    /// `onStop`) to wait for this owner's queued file writes.
    pub fn host_handle(&self) -> HostHandle {
        HostHandle(std::sync::Arc::downgrade(&self.store))
    }

    /// The calling thread becomes this owner's application thread: store
    /// requests are accepted from now until [`Runtime::drain_services`].
    pub fn start_services(&self) {
        self.lifecycle.shutdown_requested().set(false);
        self.store.begin();
        self.inspection.renew();
    }
    fn cancel_active_imports(&self) {
        if let Some((_, cancel)) = self.imports.wizard_import.borrow_mut().take() {
            cancel.cancel();
        }
        for (_, cancel) in self.imports.imports.borrow().values() {
            cancel.cancel();
        }
        for completion in self
            .imports
            .completions
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
        {
            completion.cancel.cancel();
            completion.guide.cancel();
        }
        for (_, work) in self.imports.updating.borrow().iter() {
            work.cancel.cancel();
            work.guide.cancel();
        }
    }

    pub fn drain_services(&self) -> bool {
        let deadline = crate::time::Instant::now() + self.store.drain_limit();
        self.unbind();
        self.unbind_browser();
        self.unbind_recordings();
        self.inspection.close_workers();
        self.parental_lock();
        self.backup.sync.shut_down();
        self.cancel_guide_checks();
        self.cancel_active_imports();
        self.store.close_pool();
        self.cancel_all_stream_resolutions();
        // A Recently added sort still running must not hold the analysis
        // lane's teardown barrier.
        self.vod.cancel_discovery();
        self.sports_state().quiesce();
        self.lifecycle.shutdown_requested().set(true);
        self.close_cast();
        let drained = self
            .store
            .drain_on_shutdown_until(deadline, || self.inspection.cancel_requests());
        let imports_drained = self.store.drain_pool(deadline);
        let probes_drained = self
            .inspection
            .drain_workers(deadline.saturating_duration_since(crate::time::Instant::now()));
        let cast_drained = self.drain_cast(deadline);
        let vod_drained = self.drain_vod_sessions(deadline);
        // Detached local tasks can retain this Runtime after the root closes.
        // Retire services now, rather than waiting for its last Rc to drop.
        self.store.retire();
        self.inspection.clear();
        self.repairs.borrow_mut().clear();
        drained && imports_drained && probes_drained && cast_drained && vod_drained
    }

    pub fn bind_browser(&self, observe: impl Fn() -> BrowserState + 'static) {
        *self.lifecycle.browser().borrow_mut() = Some(Rc::new(observe));
    }
    /// Detaches the browser state observer so runtime queries return default
    /// state during and after shutdown without reading disposed UI signals.
    pub fn unbind_browser(&self) {
        *self.lifecycle.browser().borrow_mut() = None;
    }
    /// Detaches the recordings UI observer so recording state updates do not
    /// invoke UI callbacks during or after shutdown.
    pub fn unbind_recordings(&self) {
        self.recordings.detach_ui();
    }

    pub(crate) fn browser(&self) -> BrowserState {
        let observer = self.lifecycle.browser().borrow().clone();
        if let Some(observe) = observer {
            #[cfg(feature = "test-support")]
            self.store.hooks.record_ui_callback();
            observe()
        } else {
            BrowserState::default()
        }
    }

    pub fn bind(&self, sink: impl Fn(RuntimeEvent) + 'static) {
        *self.lifecycle.events().borrow_mut() = Some(Rc::new(sink));
    }
    /// Detaches the UI event sink so subsequent runtime events do not invoke
    /// UI callbacks during or after shutdown.
    pub fn unbind(&self) {
        *self.lifecycle.events().borrow_mut() = None;
    }

    pub fn emit(&self, event: RuntimeEvent) {
        if let RuntimeEvent::AccountStreams(limit) = &event {
            self.catalog.set_account_streams(*limit);
            self.account_streams_reported(*limit);
        }
        Self::dispatch_event(
            self.lifecycle.events(),
            event,
            #[cfg(feature = "test-support")]
            &self.store.hooks,
        );
    }

    fn bound_events(&self) -> impl Fn(RuntimeEvent) + use<> {
        let events = Rc::downgrade(self.lifecycle.events());
        #[cfg(feature = "test-support")]
        let store = self.store.clone();
        move |event| {
            if let Some(events) = events.upgrade() {
                Self::dispatch_event(
                    &events,
                    event,
                    #[cfg(feature = "test-support")]
                    &store.hooks,
                );
            }
        }
    }

    fn dispatch_event(
        events: &RefCell<Option<EventSink>>,
        event: RuntimeEvent,
        #[cfg(feature = "test-support")] hooks: &workers::Hooks,
    ) {
        let sink = events.borrow().clone();
        if let Some(sink) = sink {
            #[cfg(feature = "test-support")]
            hooks.record_ui_callback();
            sink(event);
        }
    }

    pub(crate) fn begin_organization_edit(&self, source: SourceId) -> u64 {
        let mut edits = self.organization.edits().borrow_mut();
        let ticket = edits.entry(source).or_default();
        *ticket = ticket.wrapping_add(1);
        *ticket
    }
    pub(crate) fn organization_edit_current(&self, source: SourceId, ticket: u64) -> bool {
        self.organization.edits().borrow().get(&source) == Some(&ticket)
    }

    /// A turn at putting `source` on screen: shows of one source finish in
    /// the order they began, so one that began earlier, with older data,
    /// cannot replace a later one. Resolves when the earlier ones have
    /// finished (or were dropped); the turn ends when the guard is dropped.
    pub fn show_turn(&self, source: SourceId) -> impl std::future::Future<Output = ShowTurn> {
        let (done, next) = futures_channel::oneshot::channel();
        let earlier = self.catalog.enqueue_show(source, next);
        async move {
            if let Some(earlier) = earlier {
                let _ = earlier.await;
            }
            ShowTurn(done)
        }
    }

    pub fn schedule(&self) -> Rc<dyn Schedule> {
        self.catalog.schedule()
    }

    /// Install a generated fixture and index its channels for favorites.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_schedule(&self, schedule: Rc<dyn Schedule>) {
        favorites::rebuild_index(self, &*schedule);
        self.set_schedule(schedule);
    }

    pub(crate) fn set_schedule(&self, schedule: Rc<dyn Schedule>) -> Rc<dyn Schedule> {
        self.catalog.replace_schedule(schedule)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.sports_state().quiesce();
        // An abandoned reply can leave its discovery query on the analysis lane.
        // Cancel it before fallback draining waits for that lane's barrier.
        self.vod.cancel_discovery();
        self.recordings.detach_ui();
        self.cancel_guide_checks();
        self.cancel_active_imports();
        self.cancel_all_stream_resolutions();
        // Hosts normally drain explicitly. Unwinding or an abandoned owner must
        // also attempt to close its cipher connections before process-level
        // SQLCipher cleanup can free their private heap. These are this UI owner's lanes;
        // the independent native recording host retains its own services.
        // An explicit attempt already spent its bounded shutdown budget, even
        // if a noncooperative lane did not close. Do not spend it again in Drop.
        if !self.lifecycle.shutdown_requested().replace(true) {
            let deadline = crate::time::Instant::now() + self.store.drain_limit();
            self.inspection.close_workers();
            self.store.close_pool();
            self.close_cast();
            if !self
                .store
                .drain_on_shutdown_until(deadline, || self.inspection.cancel_requests())
            {
                log::error!("iptv persistence: fallback store drain did not finish at disposal");
            }
            if !self.store.drain_pool(deadline) {
                log::error!("iptv imports: fallback worker drain did not finish at disposal");
            }
            if !self
                .inspection
                .drain_workers(deadline.saturating_duration_since(crate::time::Instant::now()))
            {
                log::error!("iptv inspection: fallback worker drain did not finish at disposal");
            }
            if !self.drain_cast(deadline) {
                log::error!("iptv cast: relay shutdown exceeded the owner's drain deadline");
            }
            self.inspection.clear();
        }
        if !self.store.files().flush(std::time::Duration::from_secs(2)) {
            log::error!("iptv persistence: fallback file flush did not finish at disposal");
        }
        self.store.retire();
    }
}

/// What a host may ask of one owner from any thread: to wait for its queued
/// file writes. It names its owner explicitly and does not keep it alive:
/// once the owner is gone there is nothing to wait for.
#[derive(Clone)]
pub struct HostHandle(std::sync::Weak<store_service::Service>);
impl HostHandle {
    /// Observe the original synthetic source behind an actual native capability.
    #[cfg(feature = "test-support")]
    pub fn original_player_source(&self, url: &str) -> Option<iptv_core::playback::PlaySource> {
        self.0
            .upgrade()
            .and_then(|service| recordings::host::original_player_source(service.directory(), url))
    }

    #[cfg(feature = "test-support")]
    pub fn has_open_connections(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|service| service.has_open_connections())
    }

    #[cfg(feature = "test-support")]
    pub fn hold_source_preparation(&self) -> Option<TestGate> {
        self.0
            .upgrade()
            .map(|service| service.accept().hold_source_preparation())
    }
    /// Waits, at most `limit`, until every write queued so far is on disk.
    pub fn flush_files(&self, limit: std::time::Duration) -> bool {
        // A host can stop before the application root has accepted any work,
        // or after it closed.
        self.0
            .upgrade()
            .is_none_or(|service| service.files().flush(limit))
    }

    /// Reader-lane jobs accepted by this owner; synthetic diagnostics only.
    #[cfg(feature = "test-support")]
    pub fn store_reads(&self) -> u64 {
        self.0
            .upgrade()
            .expect("store_reads needs a live owner")
            .reads
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(feature = "test-support")]
    pub fn guide_check_registered(&self, source: SourceId) -> bool {
        self.0.upgrade().is_some_and(|service| {
            service
                .guide_checks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&source)
        })
    }
    #[cfg(feature = "test-support")]
    pub fn refuse_work(&self, count: usize) {
        if let Some(service) = self.0.upgrade() {
            service.hooks.refuse_work(count);
        }
    }
    #[cfg(feature = "test-support")]
    pub fn hold_reports(&self, held: bool) {
        if let Some(service) = self.0.upgrade() {
            service.hooks.hold_reports(held);
        }
    }
    #[cfg(feature = "test-support")]
    pub fn reports_waiting(&self) -> usize {
        self.0
            .upgrade()
            .map_or(0, |service| service.hooks.reports_waiting())
    }

    /// Number of wizard terminal reports processed, including stale reports.
    #[cfg(feature = "test-support")]
    pub fn wizard_reports_delivered(&self) -> usize {
        self.0.upgrade().map_or(0, |service| {
            service
                .hooks
                .wizard_reports_delivered
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    }

    /// Queue a test barrier ahead of the next analysis request.
    #[cfg(feature = "test-support")]
    pub fn hold_analysis(
        &self,
    ) -> Option<(std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>)> {
        self.0
            .upgrade()
            .map(|service| service.accept().hold_analysis())
    }

    /// Pause a FIFO writer job; the returned gate acknowledges actual entry.
    #[cfg(feature = "test-support")]
    pub fn hold_writer(&self) -> Option<TestGate> {
        self.0
            .upgrade()
            .map(|service| service.accept().hold_writer())
    }

    /// Pause the next file write immediately before filesystem publication.
    #[cfg(feature = "test-support")]
    pub fn hold_file_write(&self) -> Option<TestGate> {
        self.0.upgrade().map(|service| service.files().hold_write())
    }

    /// Pause an import after staging and before its writer request is accepted.
    #[cfg(feature = "test-support")]
    pub fn hold_import_publication(&self) -> Option<TestGate> {
        self.0
            .upgrade()
            .map(|service| service.hooks.hold_publication())
    }

    /// Acknowledges that this owner's actual store lanes have closed.
    #[cfg(feature = "test-support")]
    pub fn observe_drain(&self) -> Option<TestGate> {
        self.0
            .upgrade()
            .map(|service| service.hooks.observe_drain())
    }

    /// Acknowledges that shutdown closed admission, before its FIFO barriers.
    #[cfg(feature = "test-support")]
    pub fn observe_admission_close(&self) -> Option<TestGate> {
        self.0
            .upgrade()
            .map(|service| service.hooks.observe_admission_close())
    }

    /// Occupies this owner's store writer for `duration` after the work
    /// queued before it (the headless tests of what must not wait for it
    /// drive the app from another thread).
    #[cfg(feature = "test-support")]
    pub fn occupy_writer(&self, duration: std::time::Duration) {
        if let Some(service) = self.0.upgrade() {
            service.accept().occupy_writer(duration);
        }
    }

    /// Returns this owner's runtime-to-UI callback counter, which remains
    /// readable after the owner shuts down or is dropped.
    #[cfg(feature = "test-support")]
    pub fn ui_callback_counter(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU64>> {
        self.0
            .upgrade()
            .map(|service| service.hooks.ui_callback_counter())
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;

    #[tokio::test]
    #[cfg(feature = "test-support")]
    async fn a_failed_explicit_drain_does_not_spend_its_budget_again_in_drop() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x69; 32]))
        }));
        owner.start_services();
        owner.services().call(|_| Ok(())).await.unwrap();
        let store = owner.store.clone();
        let held = owner.host_handle().hold_writer().unwrap();
        assert!(held.wait_entered(std::time::Duration::from_secs(5)));
        store.hooks.set_drain_limit(Some(std::time::Duration::ZERO));
        assert!(!owner.drain_services());
        let repeated = store.hooks.observe_admission_close();
        drop(owner);
        let retried = repeated.wait_entered(std::time::Duration::ZERO);
        // Always release and close the actual held connection before checking
        // the regression, including when the fallback has been mutated.
        held.release();
        store.hooks.set_drain_limit(None);
        assert!(store.drain_on_shutdown_with(|| {}));
        assert!(!retried, "Drop repeated an explicit shutdown attempt");
    }

    #[test]
    fn the_worker_capability_is_the_executions_and_asking_starts_nothing() {
        use iptv_library::guide_repair::CapabilityState;
        let native = Runtime::default();
        assert!(native.has_workers());
        let probe = |owner: &Runtime| {
            owner
                .foundation_capabilities()
                .into_iter()
                .find(|capability| capability.name == "epg_probe")
                .unwrap()
                .state
        };
        assert_eq!(probe(&native), CapabilityState::Implemented);
        assert!(
            native.store.tasks.get().is_none(),
            "no runtime was made to ask"
        );

        struct Unpolled;
        impl execution::CooperativeHost for Unpolled {
            fn spawn(&self, _: execution::Task) {}
            fn delay(&self, _: std::time::Duration) -> execution::Task {
                Box::pin(std::future::pending())
            }
            fn now(&self) -> std::time::Duration {
                std::time::Duration::ZERO
            }
        }
        let mut ports = Ports::for_tests();
        ports.execution =
            std::sync::Arc::new(execution::Cooperative::new(std::sync::Arc::new(Unpolled)));
        let browser = Runtime::new(ports);
        assert!(!browser.has_workers());
        assert_eq!(probe(&browser), CapabilityState::UnsupportedHost);
    }

    #[test]
    fn storage_without_files_is_neither_locked_nor_restored() {
        // A directory no process could create: the browser host's storage
        // has no file system under it.
        let mut ports = Ports::for_tests();
        ports.directory = std::path::PathBuf::from("/proc/patina-synthetic/storage");
        ports.file_storage = false;
        let owner = Runtime::new(ports);
        assert!(owner.lock_storage().is_ok());
        assert!(owner.restore_activation()().is_ok());
    }

    #[test]
    fn independent_runtimes_index_their_schedules_without_a_sink() {
        let first = Rc::new(Runtime::default());
        let second = Runtime::default();
        for runtime in [&*first, &second] {
            runtime.set_test_schedule(Rc::new(iptv_core::guide::SyntheticSchedule));
        }
        let first_catalog = first.schedule();
        let second_catalog = second.schedule();
        let key = first_catalog.channel_key(0).unwrap();
        assert_eq!(first.favorites_channel_of(&key), Some(0));
        assert_eq!(second.favorites_channel_of(&key), Some(0));
        first.toggle_favorite(0);
        assert_eq!(first.favorite_channels(), [0]);
        assert!(second.favorite_channels().is_empty());
        first.reset_favorites();
        assert!(first.favorite_channels().is_empty());
        assert_eq!(first.favorites_channel_of(&key), Some(0));
        assert!(Rc::ptr_eq(&first.schedule(), &first_catalog));
        assert!(Rc::ptr_eq(&second.schedule(), &second_catalog));
    }

    #[test]
    fn a_late_local_reply_keeps_its_accepting_runtime() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let first = Rc::new(Runtime::default());
        let second = Rc::new(Runtime::default());
        let (reply, answer) = futures_channel::oneshot::channel();
        // The task holds the owner that accepted it; no ambient owner exists
        // for a later poll to pick up instead.
        let owner = first.clone();
        let task = async move {
            let limit = answer.await.unwrap();
            owner.catalog.set_account_streams(Some(limit));
        };
        let mut task = std::pin::pin!(task);
        let mut context = Context::from_waker(Waker::noop());
        assert_eq!(task.as_mut().poll(&mut context), Poll::Pending);
        reply.send(3).unwrap();
        assert_eq!(task.as_mut().poll(&mut context), Poll::Ready(()));
        assert_eq!(first.catalog.account_streams(), Some(3));
        assert_eq!(second.catalog.account_streams(), None);
    }

    #[test]
    fn constructing_another_runtime_leaves_an_open_owner_untouched() {
        let directory = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let mut ports = Ports::for_tests();
            ports.directory = directory.path().join(name);
            Rc::new(Runtime::new(ports))
        };
        let first = make("alpha");
        first.start_services();
        let accepted = first.services();
        assert!(accepted.is_current());
        // Constructing, starting and closing another owner changes nothing
        // the first owner or its accepted work can observe.
        let second = make("beta");
        assert!(accepted.is_current());
        assert_eq!(first.services().directory(), directory.path().join("alpha"));
        second.start_services();
        assert!(accepted.is_current());
        assert_eq!(accepted.directory(), directory.path().join("alpha"));
        assert_eq!(second.services().directory(), directory.path().join("beta"));
        assert!(second.drain_services());
        drop(second);
        assert!(accepted.is_current());
        assert!(first.services().is_current());
        // Each owner has its own settings.
        let third = make("gamma");
        *first.services().shared_settings().write().unwrap() = Some(Default::default());
        assert!(third.services().shared_settings().read().unwrap().is_none());
        assert!(first.drain_services());
        assert!(!accepted.is_current());
    }

    #[test]
    fn closing_one_library_cancels_only_its_own_imports() {
        let first = Runtime::default();
        let second = Runtime::default();
        let first_cancel = CancelToken::new();
        let second_cancel = CancelToken::new();
        first
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, first_cancel.clone()));
        second
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, second_cancel.clone()));
        drop(first);
        assert!(first_cancel.is_canceled());
        assert!(!second_cancel.is_canceled());
    }
}

mod store_service;

pub mod execution;

pub(crate) mod file_writer;

pub mod commands;

pub(crate) mod imports;

pub mod stored;

pub(crate) mod opening;

pub(crate) mod paging;

pub mod playback;

pub mod guides;

mod workers;

pub mod wizard_map;

pub(crate) mod picked_files;
pub(crate) mod private_files;

mod library;

pub(crate) mod favorites;

pub(crate) mod search;

pub mod backup;

pub(crate) mod assign;

pub(crate) mod credential_store;
pub mod model;

pub mod file_host;
pub mod settings;

#[cfg(feature = "native")]
mod native;
#[cfg(all(
    feature = "native",
    any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_os = "android"
    )
))]
pub use native::app_updates;
mod update_model;
#[cfg(not(all(
    feature = "native",
    any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_os = "android"
    )
)))]
/// Portable update status values. This host has no native update installer.
pub mod app_updates {
    pub mod github {
        pub use crate::update_model::{
            CheckError, DownloadLink, ReleaseCheck, ReleaseInfo, ReleaseStatus,
        };
    }
    pub mod state {
        pub use crate::update_model::{Channel, Frequency, Snapshot, Trigger};
    }
}

#[cfg(feature = "native")]
pub use native::network::adapter_config;
pub mod network;
mod ports;
mod publish;
pub mod store_host;
pub use ports::{Entropy, Ports, RecordingFailure};
pub mod storage;
mod threading;
pub use threading::{MaybeSend, MaybeSync};
pub mod time;

#[cfg(feature = "test-support")]
impl Runtime {
    /// Tag the next playback open on `surface` with a specific source-preparation phase.
    pub fn source_preparation_hint(
        surface: usize,
        phase: &'static str,
    ) -> boundary_delay::SourcePrepHint {
        boundary_delay::source_preparation_hint(surface, phase)
    }

    /// Bind any pending source-preparation phase hint for `surface` to `(surface, session)`.
    pub fn bind_source_preparation_session(surface: usize, session: u64) {
        boundary_delay::bind_source_preparation_session(surface, session);
    }

    /// Stage the resolved source-preparation phase for the imminent preparation call.
    pub fn stage_source_preparation_phase(
        surface: usize,
        session: u64,
        default_phase: &'static str,
    ) {
        boundary_delay::stage_source_preparation_phase(surface, session, default_phase);
    }

    /// Await an async, cancellable real-time boundary delay for `(operation, phase)`.
    pub async fn wait_boundary_delay(&self, operation: &str, phase: &str) {
        boundary_delay::wait(operation, phase, None).await;
    }

    /// Wait for an explicitly armed test hold at this boundary.
    pub async fn wait_boundary_hold(&self, operation: &str, phase: &str) {
        boundary_delay::wait_for_hold(operation, phase).await;
    }
}

#[cfg(all(test, feature = "native"))]
impl Default for Runtime {
    fn default() -> Self {
        Self::new(Ports::for_tests())
    }
}

#[cfg(all(test, feature = "native"))]
mod shutdown_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn unbind_and_drain_stop_ui_event_and_browser_callbacks() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Rc::new(Runtime::new(Ports::new(dir.path().to_owned(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x74; 32]))
        })));
        owner.start_services();
        let events = Rc::new(Cell::new(0_usize));
        let browser_reads = Rc::new(Cell::new(0_usize));
        {
            let events = Rc::clone(&events);
            owner.bind(move |_| events.set(events.get() + 1));
        }
        {
            let browser_reads = Rc::clone(&browser_reads);
            owner.bind_browser(move || {
                browser_reads.set(browser_reads.get() + 1);
                BrowserState {
                    focused_key: Some("generated".into()),
                    playing: true,
                }
            });
        }

        let busy = owner.begin_backup().expect("backup begins");
        assert_eq!(events.get(), 1);
        assert!(owner.browser().playing);
        assert_eq!(browser_reads.get(), 1);

        // Detaching stops callbacks before cancelling a pending backup (`Busy::drop`).
        owner.unbind();
        owner.unbind_browser();
        let before_events = events.get();
        let before_reads = browser_reads.get();
        drop(busy);
        owner.emit(RuntimeEvent::SettingsChanged);
        assert_eq!(owner.browser(), BrowserState::default());
        assert_eq!(events.get(), before_events);
        assert_eq!(browser_reads.get(), before_reads);

        // `drain_services` also detaches any newly bound callbacks.
        {
            let events = Rc::clone(&events);
            owner.bind(move |_| events.set(events.get() + 1));
        }
        {
            let browser_reads = Rc::clone(&browser_reads);
            owner.bind_browser(move || {
                browser_reads.set(browser_reads.get() + 1);
                BrowserState::default()
            });
        }
        assert!(owner.drain_services());
        owner.emit(RuntimeEvent::SettingsChanged);
        let _ = owner.browser();
        assert_eq!(events.get(), before_events);
        assert_eq!(browser_reads.get(), before_reads);
    }

    #[test]
    fn drain_services_cancels_active_catalog_stage_import_and_waits_for_worker_exit() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6a; 32]))
        }));
        owner.start_services();

        let cancel = CancelToken::new();
        owner
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, cancel.clone()));

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let stage_dropped = Arc::new(AtomicBool::new(false));
        let worker_finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let stage_dropped_worker = Arc::clone(&stage_dropped);
        let worker_finished_worker = Arc::clone(&worker_finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = cancel.clone();

        let worker = services.clone();
        assert!(services.submit(true, move || {
            struct StageGuard {
                _stage: iptv_store_sqlite::CatalogStage,
                dropped: Arc<AtomicBool>,
            }
            impl Drop for StageGuard {
                fn drop(&mut self) {
                    self.dropped.store(true, Ordering::SeqCst);
                }
            }
            let stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            let _guard = StageGuard {
                _stage: stage,
                dropped: stage_dropped_worker,
            };
            entered_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !cancel_worker.is_canceled() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            observed_cancel_worker.store(cancel_worker.is_canceled(), Ordering::SeqCst);
            drop(_guard);
            worker_finished_worker.store(true, Ordering::SeqCst);
        }));

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("import worker did not open CatalogStage");

        let drained = owner.drain_services();
        let canceled = cancel.is_canceled();
        let worker_saw_cancel = observed_cancel.load(Ordering::SeqCst);
        let dropped = stage_dropped.load(Ordering::SeqCst);
        let finished = worker_finished.load(Ordering::SeqCst);
        // Always cancel so the worker exits cleanly even on a failing assertion.
        cancel.cancel();

        assert!(drained, "cooperative import worker should drain cleanly");
        assert!(canceled, "drain_services must cancel active source imports");
        assert!(
            worker_saw_cancel,
            "import worker must exit due to cancellation, not loop timeout"
        );
        assert!(
            dropped && finished,
            "drain_services must not return while a CatalogStage import worker is still running"
        );
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_reports_false_when_a_catalog_stage_worker_exceeds_deadline() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6b; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_ran_worker = Arc::clone(&queued_ran);

        let worker = services.clone();
        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv();
            drop(_stage);
            let _ = done_tx.send(());
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("held worker did not open CatalogStage");

        owner
            .store
            .hooks
            .set_drain_limit(Some(std::time::Duration::ZERO));
        let drained = owner.drain_services();
        // Verify specifically that the pool itself still reports undrained while
        // the CatalogStage worker is held (independent of store-lane timeout).
        assert!(
            !owner.store.drain_pool(crate::time::Instant::now()),
            "drain_pool must report false while a CatalogStage worker is still held"
        );
        // Queued work submitted after shutdown must be refused.
        assert!(!owner.services().submit(true, move || {
            queued_ran_worker.store(true, Ordering::SeqCst);
        }));

        // Always release and wait for the held worker to exit before process teardown.
        let _ = release_tx.send(());
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("held worker did not exit after release");

        assert!(
            !drained,
            "drain_services must return false when a CatalogStage worker is still held past deadline"
        );
        assert!(!queued_ran.load(Ordering::SeqCst));
    }

    #[test]
    fn lazy_first_submit_cannot_initialize_pool_after_close_or_drain() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6c; 32]))
        }));
        owner.start_services();
        // Capture accepted Services before any pool has been lazily created.
        let accepted = owner.services();
        assert!(accepted.is_current());

        // Closing the pool before store retirement must prevent lazy creation
        // even while `accepted.is_current()` is still true.
        owner.store.close_pool();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_worker = Arc::clone(&ran);
        assert!(
            !accepted.submit(true, move || {
                ran_worker.store(true, Ordering::SeqCst);
            }),
            "close_pool must block a lazy first submit before store retirement"
        );
        assert!(owner.drain_services());
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_does_not_deadlock_when_import_worker_waits_on_store_writer() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6d; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (proceed_tx, proceed_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let _ = proceed_rx.recv();
            // Exercise a writer-lane call while the writer is held across
            // shutdown admission close.
            let sources = worker.blocking(|store| store.sources());
            let _ = result_tx.send(sources.map(|rows| rows.len()));
            drop(_stage);
            finished_worker.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not open CatalogStage");

        let writer_hold = services.hold_writer();
        assert!(writer_hold.wait_entered(std::time::Duration::from_secs(5)));
        proceed_tx.send(()).unwrap();

        // Wait causally until the worker's writer request is actually queued
        // behind `writer_hold` before starting shutdown.
        let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while owner.store.queue_stats()[0].pending == 0 {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "worker writer request was not enqueued behind writer_hold"
            );
            std::thread::yield_now();
        }

        let admission_closed = owner.store.hooks.observe_admission_close();
        let releaser = std::thread::spawn(move || {
            // Proves drain_services entered store drain (closing admission)
            // before pool drain; if pool drain ran first, admission_closed
            // would never fire and this test would time out.
            assert!(admission_closed.wait_entered(std::time::Duration::from_secs(5)));
            writer_hold.release();
            admission_closed.release();
        });

        assert!(owner.drain_services());
        releaser.join().unwrap();
        assert_eq!(
            result_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("worker did not report writer result")
                .expect("writer request queued before shutdown must succeed"),
            0
        );
        assert!(finished.load(Ordering::SeqCst));
    }

    #[test]
    fn drop_cancels_active_imports_and_guide_checks_and_drains_pool() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6e; 32]))
        }));
        owner.start_services();

        let import_cancel = CancelToken::new();
        owner
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, import_cancel.clone()));
        let generation = owner.imports.generation.with(std::cell::Cell::get);
        let (_, guide_cancel) = owner
            .schedule_guide_work(
                SourceId(2),
                generation,
                crate::guide_checks::GuideWork::Check,
            )
            .expect("guide work should schedule");

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let worker_finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker_finished_flag = Arc::clone(&worker_finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = guide_cancel.clone();

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !cancel_worker.is_canceled() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            observed_cancel_worker.store(cancel_worker.is_canceled(), Ordering::SeqCst);
            drop(_stage);
            worker_finished_flag.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not open CatalogStage");

        drop(owner);

        assert!(import_cancel.is_canceled());
        assert!(guide_cancel.is_canceled());
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "guide worker must exit due to cancellation, not loop timeout"
        );
        assert!(
            worker_finished.load(Ordering::SeqCst),
            "Runtime::drop must cancel guide checks and drain active pool workers"
        );
    }

    #[test]
    fn cancel_active_imports_cancels_wizard_completions_and_updating() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6f; 32]))
        }));
        owner.start_services();

        let wizard_cancel = CancelToken::new();
        *owner.imports.wizard_import.borrow_mut() =
            Some((iptv_core::add_playlist::ImportId(1), wizard_cancel.clone()));

        let completion_cancel = CancelToken::new();
        let completion = crate::library::import_completion(completion_cancel.clone());
        crate::library::track_import(&owner, SourceId(10), &completion);

        let updating_cancel = CancelToken::new();
        let updating = crate::library::import_completion(updating_cancel.clone());
        owner
            .imports
            .updating
            .borrow_mut()
            .push((SourceId(20), updating.clone()));

        assert!(owner.drain_services());

        assert!(wizard_cancel.is_canceled());
        assert!(owner.imports.wizard_import.borrow().is_none());
        assert!(completion.cancel.is_canceled());
        assert!(completion.guide.is_canceled());
        assert!(updating.cancel.is_canceled());
        assert!(updating.guide.is_canceled());
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn timed_out_pool_stays_tracked_across_restart_until_worker_exits() {
        use std::sync::mpsc;

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x70; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        assert!(services.submit(true, move || {
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv();
            let _ = done_tx.send(());
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("old worker did not start");

        owner
            .store
            .hooks
            .set_drain_limit(Some(std::time::Duration::ZERO));
        assert!(!owner.drain_services());

        // Restart services while the old worker is still active.
        owner.start_services();
        let restarted = owner.services();
        let (new_tx, new_rx) = mpsc::channel();
        assert!(restarted.submit(true, move || {
            let _ = new_tx.send(());
        }));
        new_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("restarted pool should accept new work");

        // Pool drain itself must still report false across restart while the
        // old pool's worker has not finished (independent of store-lane timeout).
        assert!(!owner.store.drain_pool(crate::time::Instant::now()));
        assert!(!owner.drain_services());

        let _ = release_tx.send(());
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("old worker did not exit after release");

        owner.store.hooks.set_drain_limit(None);
        owner.start_services();
        assert!(owner.drain_services());
    }

    #[test]
    fn worker_cancel_guard_cancels_post_playlist_guide_after_ui_completion_drops() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x71; 32]))
        }));
        owner.start_services();

        let cancel = CancelToken::new();
        let completion = crate::library::import_completion(cancel.clone());
        let guide = completion.guide.clone();
        crate::library::track_import(&owner, SourceId(30), &completion);

        let services = owner.services();
        let cancel_guard = services.track_import_cancel(cancel.clone());
        let guide_guard = services.track_import_cancel(guide.clone());
        let (entered_tx, entered_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = cancel.clone();
        let guide_worker = guide.clone();

        assert!(services.submit(true, move || {
            let (_cancel_guard, _guide_guard) = (cancel_guard, guide_guard);
            entered_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !cancel_worker.is_canceled()
                && !guide_worker.is_canceled()
                && std::time::Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            observed_cancel_worker.store(
                cancel_worker.is_canceled() || guide_worker.is_canceled(),
                Ordering::SeqCst,
            );
            finished_worker.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("guide worker did not start");

        // Simulate UI task disposal before drain_services(): the Weak entry in
        // imports.completions can no longer upgrade.
        drop(completion);

        let drained = owner.drain_services();
        let cancel_seen = cancel.is_canceled();
        let guide_seen = guide.is_canceled();
        cancel.cancel();
        guide.cancel();

        assert!(drained);
        assert!(cancel_seen && guide_seen);
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "guide worker must exit due to cancellation, not loop timeout"
        );
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(owner.store.tracked_import_cancels(), 0);
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_releases_held_reports_before_draining_pool() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x72; 32]))
        }));
        owner.start_services();

        let host = owner.host_handle();
        host.hold_reports(true);

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            worker.before_report();
            drop(_stage);
            finished_worker.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not reach before_report");

        let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while host.reports_waiting() == 0 {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "worker did not park inside before_report"
            );
            std::thread::yield_now();
        }

        assert!(
            owner.drain_services(),
            "drain_services must release held test reports before draining the refresh pool"
        );
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(host.reports_waiting(), 0);
    }

    #[test]
    fn close_pool_drops_queued_cancel_guards_without_deadlock_or_leak() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x73; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (started_tx, started_rx) = mpsc::channel();
        // Occupy both standard pool workers so the next submission stays queued.
        let mut releasers = Vec::new();
        for _ in 0..2 {
            let started_tx = started_tx.clone();
            let (tx, rx) = mpsc::channel();
            releasers.push(tx);
            assert!(services.submit(true, move || {
                started_tx.send(()).unwrap();
                let _ = rx.recv();
            }));
        }
        for _ in 0..2 {
            started_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("occupying worker did not start");
        }

        let queued_cancel = CancelToken::new();
        let queued_guard = services.track_import_cancel(queued_cancel.clone());
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_ran_worker = Arc::clone(&queued_ran);
        assert_eq!(owner.store.tracked_import_cancels(), 1);
        assert!(services.submit(false, move || {
            let _guard = queued_guard;
            queued_ran_worker.store(true, Ordering::SeqCst);
        }));

        // Closing the pool drops the queued closure (and its ImportCancelGuard)
        // outside Pool's state lock, canceling its token and removing it from
        // Service's tracked list without AB-BA deadlock.
        owner.store.close_pool();
        assert!(queued_cancel.is_canceled());
        assert_eq!(owner.store.tracked_import_cancels(), 0);
        assert!(!queued_ran.load(Ordering::SeqCst));

        for tx in releasers {
            let _ = tx.send(());
        }
        assert!(owner.drain_services());
    }
}
