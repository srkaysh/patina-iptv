//! App-open DVR. Durable intent is committed before acknowledgement; media workers
//! have no rendered player and use the same connection budget as viewing surfaces.
mod completion;
pub mod host;
#[cfg(test)]
mod recovery_tests;
mod shared;
#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
use crate::{Error, Runtime, store_service::Services};
use iptv_core::{
    playback::PlaySource,
    recording::{CaptureSelection, Job, JobId, MAX_BYTES, Request, Status},
};
use iptv_import::CancelToken;
use iptv_library::SourceId;
use iptv_net::playback::PlaybackPolicy;
use iptv_providers::{ContentId, model::SourceConfig};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
type RequeueCheckpoint = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(test)]
type PlaybackCompletion = (
    &'static str,
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Bounded, synthetic-only observations of the actual recording worker.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug)]
pub struct OperationObservation {
    pub elapsed: Duration,
    pub job: JobId,
    pub phase: &'static str,
}

#[cfg(feature = "test-support")]
struct OperationHistory {
    started: std::time::Instant,
    entries: std::collections::VecDeque<OperationObservation>,
}
#[cfg(feature = "test-support")]
impl Default for OperationHistory {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            entries: Default::default(),
        }
    }
}

// Captured before service/provider waits, checked again by the accepting writer.
#[derive(Clone)]
struct Admission {
    services: Services,
    recordings: Arc<State>,
    source: SourceId,
    incarnation: String,
    target: iptv_core::parental::Target,
    parental: crate::parental::Snapshot,
}
const RECORDING_ACCESS_CHANGED: &str = "Recording access changed";
const STALE_RECORDING_TARGET: &str = "Saved guide channel is unavailable";

fn stale_recording_selection() -> Error {
    Error::from_recording_request_refusal(iptv_core::recording::RequestRefusal::StaleAiring)
}

impl Admission {
    fn authorize(
        &self,
        store: &iptv_store_sqlite::Store,
        stale_source: &'static str,
    ) -> iptv_store_sqlite::Result<()> {
        use iptv_store_sqlite::StoreError;
        if !self.services.is_current() || self.recordings.is_stopping() {
            return Err(StoreError::Unavailable(RECORDING_ACCESS_CHANGED));
        }
        match store.source_incarnation(self.source) {
            Ok(current) if current == self.incarnation => {}
            Ok(_) | Err(StoreError::SourceNotFound(_)) => {
                return Err(StoreError::Unavailable(stale_source));
            }
            Err(error) => return Err(error),
        }
        if !crate::store_service::ParentalRepo::native_allowed(store, &self.target, &self.parental)?
        {
            return Err(StoreError::Unavailable(RECORDING_ACCESS_CHANGED));
        }
        Ok(())
    }
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(i64::MAX as u64) as i64)
}

// Private in-memory identities; neither keys nor credentials are logged/persisted.
#[derive(Clone, PartialEq, Eq)]
enum Account {
    Xtream(String, String),
    Emby(String, String),
    Stalker(Vec<String>, String),
    // M3U cannot establish account equivalence. Conservatively share a budget.
    Unknown,
}
fn account(config: &SourceConfig) -> Account {
    match config {
        SourceConfig::Xtream(c) => Account::Xtream(
            iptv_providers::xtream::normalize_server_url(&c.server_url)
                .unwrap_or_else(|_| c.server_url.clone()),
            c.username.expose().into(),
        ),
        SourceConfig::Stalker(c) => {
            let mut endpoints = iptv_providers::stalker::endpoint_candidates(&c.portal_url)
                .unwrap_or_else(|_| vec![c.portal_url.clone()]);
            endpoints.sort();
            Account::Stalker(endpoints, c.mac.expose().into())
        }
        SourceConfig::Emby(c) => match &c.auth {
            iptv_providers::model::EmbyAuth::Session {
                server_id, user_id, ..
            } => Account::Emby(server_id.clone(), user_id.clone()),
            iptv_providers::model::EmbyAuth::SignIn { .. } => Account::Unknown,
        },
        SourceConfig::M3u(_) => Account::Unknown,
    }
}
#[derive(Clone)]
struct Lease {
    source: i64,
    account: Account,
    limit: u32,
    input: Option<Arc<shared::Incoming>>,
    pending: Option<u64>,
}
impl Lease {
    fn connection(&self) -> Option<u64> {
        self.input.as_ref().map(|input| input.id).or(self.pending)
    }
}
fn same_account(a: &Account, b: &Account) -> bool {
    match (a, b) {
        (Account::Unknown, _) | (_, Account::Unknown) => true,
        (Account::Stalker(a, mac_a), Account::Stalker(b, mac_b)) => {
            mac_a == mac_b && a.iter().any(|url| b.contains(url))
        }
        _ => a == b,
    }
}
#[derive(Default)]
struct Data {
    accounts: HashMap<i64, Account>,
    scopes: HashMap<i64, (String, SourceConfig)>,
    viewer_revision: HashMap<usize, u64>,
    source_incarnations: HashMap<i64, String>,
    limits: HashMap<i64, u32>,
    provider_limits: HashMap<i64, u32>,
    viewers: HashMap<usize, Lease>,
    /// Surfaces whose next `reserve_live_viewing` is a recovery open and must
    /// not reuse their own prior `LiveInput` (while keeping their lease intact
    /// until reservation so replacement admission counts the old sole input as
    /// superseded rather than an extra connection).
    force_fresh: std::collections::HashSet<usize>,
    external_viewer: Option<Lease>,
    cast_viewers: HashMap<u64, Lease>,
    inputs: HashMap<u64, shared::Registered>,
    suspended_viewers: HashMap<usize, Lease>,
    active: HashMap<JobId, (Lease, CancelToken)>,
    /// Why the host stopped a running capture early ([`host::stop_captures`]):
    /// it ends as a partial recording with this reason, not as one the
    /// viewer stopped.
    stop_reasons: HashMap<JobId, &'static str>,
    jobs: Vec<Job>,
    finalization_errors: std::collections::HashSet<JobId>,
    unshareable: shared::Unshareable,
    /// What the host was last told ([`State::publish_schedule`]).
    published_schedule: Option<bool>,
    intent_revision: u64,
    ready: bool,
    stopped: bool,
    completed_run: u64,
    shutdown_phase: ShutdownPhase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ShutdownPhase {
    #[default]
    Idle,
    Starting,
    StartupRecover,
    StartupRefreshAccounts,
    StartupRetryWait,
    RetiringUnusedInputs,
    JoiningActiveTasks,
    RetiringUnusedInputsAtShutdown,
    RefreshAccounts,
    ReadRecordingJobs,
    PublishSchedule,
    ProcessingJobs,
    IdleWait,
    RetiringService,
    RetiringServiceWriterBarrier,
    RetiringServiceReaderBarrier,
    RetiringServiceAnalysisBarrier,
    RetiringServiceRetire,
    Completed,
    ServiceRetireFailed,
}

impl ShutdownPhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::StartupRecover => "startup-recover",
            Self::StartupRefreshAccounts => "startup-refresh-accounts",
            Self::StartupRetryWait => "startup-retry-wait",
            Self::RetiringUnusedInputs => "retiring-unused-inputs",
            Self::JoiningActiveTasks => "joining-active-tasks",
            Self::RetiringUnusedInputsAtShutdown => "retiring-unused-inputs-at-shutdown",
            Self::RefreshAccounts => "refresh-accounts",
            Self::ReadRecordingJobs => "read-recording-jobs",
            Self::PublishSchedule => "publish-schedule",
            Self::ProcessingJobs => "processing-jobs",
            Self::IdleWait => "idle-wait",
            Self::RetiringService => "retiring-service",
            Self::RetiringServiceWriterBarrier => "retiring-service:writer-barrier",
            Self::RetiringServiceReaderBarrier => "retiring-service:reader-barrier",
            Self::RetiringServiceAnalysisBarrier => "retiring-service:analysis-barrier",
            Self::RetiringServiceRetire => "retiring-service:retire",
            Self::Completed => "completed",
            Self::ServiceRetireFailed => "service-retire-failed",
        }
    }
}
impl Data {
    /// Whether a capture is running or due at `at`: what the host keeps
    /// running for (Android's foreground service and watchdog, a desktop's
    /// idle-sleep hold).
    fn schedule(&self, at: i64) -> bool {
        !self.active.is_empty()
            || self.jobs.iter().any(|job| {
                job.status == Status::Scheduled && job.request.start <= at && job.request.end > at
            })
    }
    fn lease(&self, source: i64) -> Lease {
        Lease {
            source,
            account: self
                .accounts
                .get(&source)
                .cloned()
                .unwrap_or(Account::Unknown),
            limit: self
                .provider_limits
                .get(&source)
                .copied()
                .unwrap_or(u32::MAX),
            input: None,
            pending: None,
        }
    }
    fn capacity(&self, source: i64, replacing: Option<usize>) -> bool {
        self.capacity_with(source, replacing, None)
    }
    fn capacity_with(&self, source: i64, replacing: Option<usize>, input: Option<u64>) -> bool {
        self.capacity_for(&self.lease(source), replacing, input)
    }
    fn capacity_for(&self, wanted: &Lease, replacing: Option<usize>, input: Option<u64>) -> bool {
        self.capacity_count(wanted, replacing, input, true, true)
    }
    fn capacity_count(
        &self,
        wanted: &Lease,
        replacing: Option<usize>,
        input: Option<u64>,
        count_retiring: bool,
        // Recordings, the external player and Cast.
        count_claims: bool,
    ) -> bool {
        let source = wanted.source;
        let same = |lease: &Lease| same_account(&lease.account, &wanted.account);
        // A replacement may retire its sole old viewer owner before opening.
        // Other admissions still count that registry entry until closure joins.
        let superseded = replacing
            .and_then(|surface| {
                self.viewers
                    .get(&surface)
                    .or_else(|| self.suspended_viewers.get(&surface))
            })
            .and_then(Lease::connection)
            .filter(|id| {
                !self.viewers.iter().any(|(surface, lease)| {
                    Some(*surface) != replacing && lease.connection() == Some(*id)
                }) && !self
                    .active
                    .values()
                    .any(|(lease, _)| lease.connection() == Some(*id))
                    && !self.suspended_viewers.iter().any(|(surface, lease)| {
                        Some(*surface) != replacing && lease.connection() == Some(*id)
                    })
            });
        // Existing leases retain their original account and limit when a playlist is edited.
        let leases = self
            .viewers
            .iter()
            .filter(|(surface, _)| Some(**surface) != replacing)
            .map(|(_, lease)| lease)
            .chain(
                self.active
                    .values()
                    .map(|(lease, _)| lease)
                    .chain(self.external_viewer.iter())
                    .chain(self.cast_viewers.values())
                    .filter(move |_| count_claims),
            )
            .chain(
                self.inputs
                    .iter()
                    .filter(|(id, registered)| {
                        Some(**id) != superseded
                            && (count_retiring || (!registered.closing && self.retained(**id)))
                            // A connection only a recording holds ends with it.
                            && (count_claims || self.viewed(**id))
                    })
                    .map(|(_, input)| &input.lease),
            )
            .chain(
                self.suspended_viewers
                    .iter()
                    .filter(|(surface, lease)| {
                        Some(**surface) != replacing && lease.input.is_some()
                    })
                    .map(|(_, lease)| lease),
            )
            .filter(|lease| same(lease));
        let mut inputs = vec![input];
        let mut limit = wanted
            .limit
            .min(self.limits.get(&source).copied().unwrap_or(1));
        let mut occupied = std::collections::HashSet::new();
        for lease in leases {
            occupied.insert(lease.source);
            inputs.push(lease.connection());
            limit = limit.min(lease.limit);
        }
        for (id, account) in &self.accounts {
            // Unknown M3U association matters while it owns a connection. An
            // idle playlist cannot establish an alias or lower another account's
            // allowance just by being present in the library.
            let known =
                !matches!(account, Account::Unknown) && !matches!(wanted.account, Account::Unknown);
            if same_account(account, &wanted.account)
                && (*id == source || occupied.contains(id) || known)
            {
                limit = limit
                    .min(self.lease(*id).limit)
                    .min(self.limits.get(id).copied().unwrap_or(1));
            }
        }
        iptv_core::live::upstream_count(inputs) <= limit as usize
    }
}
struct ContextEntry {
    pointer: usize,
    config: SourceConfig,
    value: iptv_guide::playback::PlaybackContext,
}
#[derive(Default)]
struct Execution {
    generation: u64,
    started: bool,
    shutdown: CancelToken,
}
/// Cancellation and serialization for one viewing surface's preparation.
type SurfacePreparation = (CancelToken, Arc<tokio::sync::Mutex<()>>);

#[derive(Default)]
pub(crate) struct State {
    host: Mutex<Option<Arc<crate::store_service::Service>>>,
    data: Mutex<Data>,
    changed: Condvar,
    publication: Mutex<()>,
    execution: Mutex<Execution>,
    contexts: Mutex<HashMap<i64, ContextEntry>>,
    inputs_changed: tokio::sync::Notify,
    job_list_ready: tokio::sync::Notify,
    // Connection IDs belong to this directory-owned registry, including retries.
    next_input: AtomicU64,
    next_preparation: AtomicU64,
    preparations: Mutex<HashMap<usize, SurfacePreparation>>,
    #[cfg(test)]
    preparation_arrivals: Mutex<HashMap<usize, tokio::sync::oneshot::Sender<()>>>,
    #[cfg(all(test, feature = "test-support"))]
    account_refresh: Mutex<Option<Arc<crate::testing::GateState>>>,
    media_ops: Arc<tokio::sync::Mutex<()>>,
    // Serializes an explicit Stop with the shutdown writer's requeue.
    capture_changes: tokio::sync::Mutex<()>,
    #[cfg(feature = "test-support")]
    operation_history: Mutex<OperationHistory>,
    #[cfg(test)]
    playback_completion: Mutex<Option<PlaybackCompletion>>,
    #[cfg(test)]
    shutdown_requeue: Mutex<Option<RequeueCheckpoint>>,
    #[cfg(test)]
    startup_recovery: Mutex<Option<tokio::sync::mpsc::UnboundedSender<bool>>>,
    playback: Mutex<Option<(JobId, iptv_net::recording_file::RecordingFile)>>,
}
/// Retained media ready for the player to adopt. Dropping it closes the
/// candidate relay and leaves the existing playback lease in place.
pub struct PreparedRecording {
    id: JobId,
    relay: iptv_net::recording_file::RecordingFile,
    target: iptv_core::parental::Target,
    services: Services,
    _media_operation: tokio::sync::OwnedMutexGuard<()>,
}

impl State {
    const STOP_LIMIT: Duration = Duration::from_secs(15);

    #[cfg(feature = "test-support")]
    fn observe_operation(&self, job: JobId, phase: &'static str) {
        let mut history = self
            .operation_history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let elapsed = history.started.elapsed();
        if history.entries.len() == 64 {
            history.entries.pop_front();
        }
        history.entries.push_back(OperationObservation {
            elapsed,
            job,
            phase,
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn execution(&self) -> std::sync::MutexGuard<'_, Execution> {
        self.execution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn is_stopping(&self) -> bool {
        let execution = self.execution();
        execution.started && execution.shutdown.is_canceled() && !self.lock().stopped
    }
    fn publish_schedule(&self, services: &Services, revision: u64, force: bool) -> bool {
        // The common poll must not wait for an unchanged, slow host call
        // before it can start due captures.
        if !force {
            let data = self.lock();
            if data.intent_revision == revision
                && data.published_schedule == Some(data.schedule(now()))
            {
                return true;
            }
        }
        // UI acknowledgements and native polls publish in order. A late poll
        // cannot replace what a newly accepted capture asked for.
        let _publication = self
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !services.is_current() {
            return false;
        }
        let (generation, stopping) = {
            let execution = self.execution();
            (
                execution.generation,
                execution.started && execution.shutdown.is_canceled(),
            )
        };
        let active = {
            let data = self.lock();
            if data.intent_revision != revision {
                return false;
            }
            // A cold/restarted host first reconciles durable jobs. Its first
            // successful poll publishes after loading the snapshot.
            if !data.ready || stopping {
                return true;
            }
            let schedule = data.schedule(now());
            if !force && data.published_schedule == Some(schedule) {
                return true;
            }
            schedule
        };
        (services.ports().recording_schedule)(active);
        let execution = self.execution();
        if !services.is_current() || execution.generation != generation {
            return false;
        }
        let mut data = self.lock();
        if data.intent_revision == revision {
            data.published_schedule = Some(active);
        }
        true
    }
    pub(crate) fn set_shutdown_phase(&self, phase: ShutdownPhase) {
        self.lock().shutdown_phase = phase;
        self.changed.notify_all();
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn wait_for_shutdown_phase(&self, phase: ShutdownPhase, limit: Duration) -> bool {
        let data = self.lock();
        let (data, _) = self
            .changed
            .wait_timeout_while(data, limit, |data| data.shutdown_phase != phase)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data.shutdown_phase == phase
    }

    pub(crate) fn stop(&self) -> bool {
        self.stop_with_diagnostics().stopped
    }

    pub(crate) fn stop_with_diagnostics(&self) -> host::StopDiagnostics {
        self.stop_with_limit_diagnostics(Self::STOP_LIMIT)
    }

    fn request_shutdown(&self) -> Option<u64> {
        self.cancel_all_preparations();
        let execution = self.execution();
        if !execution.started {
            return None;
        }
        execution.shutdown.cancel();
        self.job_list_ready.notify_waiters();
        Some(execution.generation)
    }

    fn request_idle_shutdown(&self) -> Option<u64> {
        let generation = {
            let execution = self.execution();
            if !execution.started {
                return Some(0);
            }
            let data = self.lock();
            if !execution.shutdown.is_canceled()
                && !data.stopped
                && (!data.active.is_empty()
                    || (data.ready && data.jobs.iter().any(|job| job.status.active())))
            {
                return None;
            }
            // A capture reserves its lease under the same mutex.
            execution.shutdown.cancel();
            execution.generation
        };
        self.cancel_all_preparations();
        self.job_list_ready.notify_waiters();
        Some(generation)
    }

    fn stop_with_limit_diagnostics(&self, limit: Duration) -> host::StopDiagnostics {
        self.wait_for_shutdown(self.request_shutdown().unwrap_or(0), limit)
    }

    fn wait_for_shutdown(&self, generation: u64, limit: Duration) -> host::StopDiagnostics {
        // A replacement may already be running when this waiter wakes. Wait
        // for the execution we canceled, rather than its successor's flag.
        match self
            .changed
            .wait_timeout_while(self.lock(), limit, |d| d.completed_run < generation)
        {
            Ok((data, _)) => host::StopDiagnostics {
                stopped: data.completed_run >= generation,
                canceled_generation: generation,
                completed_generation: data.completed_run,
                phase: data.shutdown_phase.as_str(),
                active_captures: data.active.len(),
            },
            Err(poisoned) => {
                let (data, _) = poisoned.into_inner();
                host::StopDiagnostics {
                    stopped: data.completed_run >= generation,
                    canceled_generation: generation,
                    completed_generation: data.completed_run,
                    phase: data.shutdown_phase.as_str(),
                    active_captures: data.active.len(),
                }
            }
        }
    }
}

pub(crate) struct OwnerState {
    shared: Arc<State>,
    detached: std::cell::Cell<bool>,
}
impl OwnerState {
    pub(crate) fn new(shared: Arc<State>) -> Self {
        Self {
            shared,
            detached: std::cell::Cell::new(false),
        }
    }
    pub(crate) fn shared(&self) -> &std::sync::Arc<State> {
        &self.shared
    }
    pub(crate) fn is_detached(&self) -> bool {
        self.detached.get()
    }
    pub(crate) fn detach_ui(&self) {
        if !self.detached.replace(true) {
            self.shared.detach_ui();
        }
    }
}

/// Media lives beside the catalog directory, so catalog restore cannot delete
/// recordings. This app-managed directory is private and excluded from OS backup.
pub fn media_directory(root: &Path) -> PathBuf {
    let mut name = root.file_name().unwrap_or_default().to_os_string();
    name.push("-recordings");
    root.with_file_name(name)
}
fn path(services: &Services, id: JobId, partial: bool) -> PathBuf {
    media_directory(services.directory()).join(format!(
        "{}.{}",
        id.0,
        if partial { "part" } else { "ts" }
    ))
}

// Android app sandboxes prohibit hard links. Linux's no-replace rename keeps
// finalization atomic without overwriting previously acknowledged media.
fn finalize_name(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both C strings stay alive through the synchronous syscall;
        // AT_FDCWD and RENAME_NOREPLACE (1) are Linux kernel constants.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                1u32,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }
}

/// Called on file workers only. A stopped partial remains readable even when
/// the filesystem could not publish its final name; active jobs never use it.
fn retained_media(services: &Services, id: JobId, partial: bool) -> Option<(PathBuf, u64)> {
    [false, true].into_iter().find_map(|is_partial| {
        if is_partial && !partial {
            return None;
        }
        let file = path(services, id, is_partial);
        let metadata = std::fs::symlink_metadata(&file).ok()?;
        let bytes = metadata.len() / 188 * 188;
        (metadata.is_file() && !metadata.file_type().is_symlink() && bytes > 0)
            .then_some((file, bytes))
    })
}

impl Runtime {
    /// The allowance the recording host learned for `source`'s provider.
    pub(crate) fn recorded_provider_limit(&self, source: SourceId) -> Option<u32> {
        self.recordings
            .shared()
            .lock()
            .provider_limits
            .get(&source.0)
            .copied()
    }

    /// The shown playlist's account reported the streams it allows at once
    /// (`limit`): admission counts with it from now on, not from the next
    /// periodic [`Runtime::sync_recording_contexts`].
    pub(crate) fn account_streams_reported(&self, limit: Option<u32>) {
        let (Some(source), Some(limit)) = (self.catalog.shown_source(), limit) else {
            return;
        };
        if self.recordings.is_detached() {
            return;
        }
        let settings = self.services().settings();
        let mut data = self.recordings.shared().lock();
        data.provider_limits.insert(source.0, limit);
        if data.limits.contains_key(&source.0) {
            data.limits
                .insert(source.0, connection_limit(&settings, Some(limit)));
        }
    }

    pub fn start_recordings(&self) {
        self.start_recording_host();
    }
    /// Synchronize imported sessions/limits without sharing UI-owned Rc state.
    pub fn sync_recording_contexts(&self) {
        if self.recordings.is_detached() {
            return;
        }
        if let Some(host) = self
            .recordings
            .shared()
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            *host
                .accept()
                .shared_settings()
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(self.services().settings());
        }
        let mut data = self.recordings.shared().lock();
        if let (Some(source), Some(limit)) =
            (self.catalog.shown_source(), self.catalog.account_streams())
        {
            data.provider_limits.insert(source.0, limit);
        }
        for (source, limit) in self.catalog.provider_limits().borrow().iter() {
            if let Some(limit) = limit {
                data.provider_limits.insert(source.0, *limit);
            }
        }
        let mut contexts = self
            .recordings
            .shared()
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut keep = |source: SourceId, schedule: &iptv_guide::EpgSchedule| {
            let Some(context) = schedule.shared_playback() else {
                return;
            };
            let Some(config) = crate::library::source_details(self, source).map(|s| s.config)
            else {
                return;
            };
            let pointer = std::rc::Rc::as_ptr(&context) as usize;
            if let Some(entry) = contexts
                .get_mut(&source.0)
                .filter(|entry| entry.pointer == pointer)
            {
                // Reauthentication updates the shared session, but cannot relabel an
                // old context with credentials edited after that import.
                entry.value = (*context).clone();
            } else {
                contexts.insert(
                    source.0,
                    ContextEntry {
                        pointer,
                        config,
                        value: (*context).clone(),
                    },
                );
            }
        };
        for (source, schedule) in self.catalog.schedule_parts().borrow().iter() {
            keep(*source, schedule);
        }
        if let Some(single) = self.catalog.single_schedule().borrow().as_ref() {
            keep(single.source, &single.schedule);
            if let Some(limit) = single.limit {
                data.provider_limits.insert(single.source.0, limit);
            }
        }
    }
    /// The external player replaces the primary viewer and keeps its own
    /// account claim even when Android suspends its native surfaces.
    pub fn reserve_external_viewing(&self, source: SourceId) -> Option<Box<dyn Send>> {
        if self.recordings.is_detached() {
            return None;
        }
        struct ExternalViewer(Arc<State>);
        impl Drop for ExternalViewer {
            fn drop(&mut self) {
                self.0.lock().external_viewer.take();
            }
        }
        let mut data = self.recordings.shared().lock();
        if data.external_viewer.is_some() || !data.capacity(source.0, Some(0)) {
            return None;
        }
        data.external_viewer = Some(data.lease(source.0));
        Some(Box::new(ExternalViewer(self.recordings.shared().clone())))
    }

    /// Reserves a Cast session's upstream slot while replacing the main viewer.
    /// The HLS relay opens its input after the local transport has retired.
    pub fn reserve_cast_viewing(&self, source: SourceId) -> Option<Box<dyn Send>> {
        if self.recordings.is_detached() {
            return None;
        }
        struct Claim(Arc<State>, u64);
        impl Drop for Claim {
            fn drop(&mut self) {
                self.0.lock().cast_viewers.remove(&self.1);
            }
        }
        let mut data = self.recordings.shared().lock();
        if !data.capacity(source.0, Some(0)) {
            return None;
        }
        let id = self
            .recordings
            .shared()
            .next_input
            .fetch_add(1, Ordering::Relaxed);
        let lease = data.lease(source.0);
        data.cast_viewers.insert(id, lease);
        Some(Box::new(Claim(self.recordings.shared().clone(), id)))
    }

    /// Called before changing a viewing surface, including multiview. A retry of
    /// an existing surface retains its reservation; PiP adds no reservation.
    pub fn reserve_viewing(&self, surface: usize, source: SourceId) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let mut data = self.recordings.shared().lock();
        if (!data.active.is_empty()
            || data.external_viewer.is_some()
            || !data.cast_viewers.is_empty())
            && !data.capacity(source.0, Some(surface))
        {
            return false;
        }
        self.recordings.shared().cancel_preparation(surface);
        let lease = data.lease(source.0);
        data.suspended_viewers.remove(&surface);
        *data.viewer_revision.entry(surface).or_default() += 1;
        data.viewers.insert(surface, lease);
        drop(data);
        self.retire_previous_viewing(surface);
        true
    }
    pub fn release_viewing(&self, surface: usize) {
        self.release_viewing_when(surface, |_| true);
    }

    /// Current viewing reservation for staging a replacement on this surface.
    /// A later reserve, suspend or release will invalidate the revision.
    pub fn viewing_reservation_revision(&self, surface: usize) -> Option<u64> {
        let data = self.recordings.shared().lock();
        data.viewers.get(&surface)?;
        data.viewer_revision.get(&surface).copied()
    }

    /// Releases a staged reservation only if it still owns the surface.
    pub fn release_viewing_revision(&self, surface: usize, revision: u64) -> bool {
        self.release_viewing_when(surface, |current| current == Some(revision))
    }

    fn release_viewing_when(
        &self,
        surface: usize,
        matches: impl FnOnce(Option<u64>) -> bool,
    ) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let mut data = self.recordings.shared().lock();
        if !matches(data.viewer_revision.get(&surface).copied()) {
            return false;
        }
        self.recordings.shared().cancel_preparation(surface);
        *data.viewer_revision.entry(surface).or_default() += 1;
        data.force_fresh.remove(&surface);
        data.viewers.remove(&surface);
        data.suspended_viewers.remove(&surface);
        drop(data);
        self.retire_previous_viewing(surface);
        true
    }
    /// Marks `surface`'s next live reservation as a recovery open: it will not
    /// reuse its own prior input, while keeping its viewer lease in place until
    /// `reserve_live_viewing` so replacement admission excludes its retiring
    /// sole input from account capacity.
    pub fn begin_viewing_recovery(&self, surface: usize) {
        self.recordings.shared().cancel_preparation(surface);
        if self.recordings.is_detached() {
            return;
        }
        let mut data = self.recordings.shared().lock();
        data.force_fresh.insert(surface);
    }
    pub fn recording_snapshot(&self) -> Vec<Job> {
        self.recordings.shared().lock().jobs.clone()
    }

    async fn recording_admission(
        &self,
        request: &Request,
        selected_incarnation: Option<&str>,
    ) -> Result<Admission, Error> {
        let services = self.services();
        let source = SourceId(request.source);
        let incarnation = services
            .read(move |store| store.source_incarnation(source))
            .await;
        let incarnation = match (selected_incarnation, incarnation) {
            (Some(expected), Ok(current)) if expected != current => {
                return Err(stale_recording_selection());
            }
            (Some(_), Err(iptv_store_sqlite::StoreError::SourceNotFound(_))) => {
                return Err(stale_recording_selection());
            }
            (_, result) => result?,
        };
        let target = iptv_core::parental::Target::recording(request);
        self.parental_check(&target)
            .await
            .map_err(|_| Error::unavailable("Unlock this recording with the parental PIN"))?;
        let parental = self.parental_snapshot();
        Ok(Admission {
            services,
            recordings: self.recordings.shared().clone(),
            source,
            incarnation,
            target,
            parental,
        })
    }

    /// Accepts a recording of `request`, which the recorder starts at its
    /// start time (Record now asks for now). The app offers nothing that
    /// starts later: scheduled recording is retired.
    pub async fn schedule_recording(&self, request: Request) -> Result<JobId, Error> {
        self.schedule_capture_with_selection(request, None).await
    }

    /// Accepts an adjusted capture window for the viewer's original selection.
    pub async fn schedule_capture(
        &self,
        request: Request,
        selection: CaptureSelection,
    ) -> Result<JobId, Error> {
        self.schedule_capture_with_selection(request, Some(selection))
            .await
    }

    async fn schedule_capture_with_selection(
        &self,
        request: Request,
        selection: Option<CaptureSelection>,
    ) -> Result<JobId, Error> {
        if let Some(selection) = &selection {
            let original = selection.original();
            if request.source != original.source
                || request.channel != original.channel
                || request.title != original.title
                || (matches!(selection, CaptureSelection::Airing(_))
                    && !(original.start..original.end).contains(&now()))
            {
                return Err(stale_recording_selection());
            }
        }
        request
            .validate(now())
            .map_err(Error::from_recording_request_refusal)?;
        let admission = self
            .recording_admission(
                &request,
                selection.as_ref().map(CaptureSelection::incarnation),
            )
            .await?;
        if self.recordings.shared().is_stopping() || !self.services().is_current() {
            return Err(Error::unavailable("Recording service unavailable"));
        }
        self.sync_recording_contexts();
        self.start_recordings();
        // Startup reconciliation must precede newly accepted record-now jobs.
        for _ in 0..100 {
            if self.recordings.shared().lock().ready {
                break;
            }
            self.services()
                .spawn(async { tokio::time::sleep(Duration::from_millis(20)).await })
                .await
                .map_err(|_| Error::unavailable("Recording service unavailable"))?;
        }
        if !self.recordings.shared().lock().ready {
            return Err(Error::unavailable("Recording service unavailable"));
        }
        refresh_accounts(&self.services(), self.recordings.shared())
            .await
            .map_err(|_| Error::unavailable("Recording sources unavailable"))?;
        self.recordings.shared().retire_unused().await;
        // Say why a capture cannot complete before it starts: the library's
        // budget and the free space it needs, then a provider connection.
        if request.start <= now() {
            let root = self.services().directory().to_owned();
            let active: Vec<_> = self
                .recordings
                .shared()
                .lock()
                .active
                .keys()
                .copied()
                .collect();
            let seconds = request.end - now();
            let checked = self
                .services()
                .spawn_blocking(move || space_admission(&root, &active, seconds))
                .await;
            checked.map_err(|_| Error::unavailable("Recording service unavailable"))??;
        }
        if request.start <= now() && !self.recordings.shared().lock().recording_capacity(&request) {
            return Err(Error::unavailable(
                "No provider connection available; stop another stream or check Streams at once",
            ));
        }
        let mut random = [0u8; 8];
        (self.services().ports().entropy)(&mut random)
            .map_err(|_| Error::unavailable("Recording identity unavailable"))?;
        let id = JobId((i64::from_ne_bytes(random) & i64::MAX).max(1));
        #[cfg(feature = "test-support")]
        crate::boundary_delay::wait_for_hold("recording", "before_schedule_write").await;
        let id = self
            .services()
            .call(move |store| {
                store.schedule_recording_checked(id, &request, now(), |store| {
                    let stale_source = if selection.is_some() {
                        STALE_RECORDING_TARGET
                    } else {
                        RECORDING_ACCESS_CHANGED
                    };
                    admission.authorize(store, stale_source)?;
                    if let Some(CaptureSelection::Airing(target)) = &selection
                        && !store.recording_target_current(target, now())?
                    {
                        return Err(iptv_store_sqlite::StoreError::Unavailable(
                            STALE_RECORDING_TARGET,
                        ));
                    }
                    Ok(())
                })
            })
            .await
            .map_err(|err| match err {
                iptv_store_sqlite::StoreError::Unavailable(STALE_RECORDING_TARGET) => {
                    stale_recording_selection()
                }
                _ => Error::unavailable(
                    "Recording could not be scheduled; check the channel and recording times",
                ),
            })?;
        #[cfg(feature = "test-support")]
        self.recordings
            .shared()
            .observe_operation(id, "intent persisted");
        self.acknowledge_recording(id).await?;
        #[cfg(feature = "test-support")]
        self.recordings
            .shared()
            .observe_operation(id, "start acknowledged");
        Ok(id)
    }
    pub(crate) async fn acknowledge_recording(&self, id: JobId) -> Result<(), Error> {
        if let Some(job) = self
            .services()
            .read(move |store| store.recording_job(id))
            .await?
        {
            {
                let mut data = self.recordings.shared().lock();
                data.intent_revision += 1;
                data.jobs.retain(|existing| existing.id != id);
                data.jobs.push(job);
            }
            self.publish_recording_schedule().await?;
        }
        Ok(())
    }
    /// Tells the host at once whether a capture is running or due, so it
    /// keeps running (or lets go) for it.
    async fn publish_recording_schedule(&self) -> Result<(), Error> {
        let services = self.services();
        loop {
            if !services.is_current() {
                return Err(Error::unavailable("Recording service unavailable"));
            }
            let revision = self.recordings.shared().lock().intent_revision;
            let state = self.recordings.shared().clone();
            let work = services.clone();
            let published = services
                .spawn_blocking(move || state.publish_schedule(&work, revision, true))
                .await
                .map_err(|_| Error::unavailable("Recording service unavailable"))?;
            if published && self.recordings.shared().lock().intent_revision == revision {
                return Ok(());
            }
        }
    }

    /// Explicit Cancel competes only with the scheduler's Scheduled claim.
    /// A reserved worker slot does not mean the worker has won that claim.
    pub async fn cancel_recording(&self, id: JobId) -> Result<(), Error> {
        let canceled = self
            .retire_scheduled_recording(id)
            .await?
            .ok_or_else(|| Error::unavailable("Recording unavailable"))?;
        self.retain_stopped_media(&canceled).await
    }

    async fn retire_scheduled_recording(&self, id: JobId) -> Result<Option<Job>, Error> {
        Ok(self
            .services()
            .call(move |store| {
                let Some(mut job) = store.recording_job(id)? else {
                    return Ok(None);
                };
                if job.status != Status::Scheduled {
                    return Ok(None);
                }
                let (status, message) = if job.bytes == 0 {
                    (Status::Canceled, "Canceled")
                } else {
                    (Status::Partial, "Stopped by you")
                };
                if !store.transition_recording(id, Status::Scheduled, status, job.bytes, message)? {
                    return Ok(None);
                }
                job.status = status;
                Ok(Some(job))
            })
            .await?)
    }

    async fn retain_stopped_media(&self, job: &Job) -> Result<(), Error> {
        if job.status == Status::Partial
            && matches!(
                recover_media(&self.services(), job).await,
                completion::Transition::Failed
            )
        {
            return Err(Error::unavailable(
                "Recording media needs recovery; check storage",
            ));
        }
        Ok(())
    }

    pub async fn stop_recording(&self, id: JobId) -> Result<(), Error> {
        let state = self.recordings.shared();
        #[cfg(feature = "test-support")]
        state.observe_operation(id, "stop requested");
        let signal_worker = || {
            if let Some((_, stop)) = state.lock().active.get(&id) {
                stop.cancel();
            }
        };
        let stopped = {
            let _change = state.capture_changes.lock().await;
            signal_worker();
            // A worker that already started parking can finish first. Read
            // the resulting Scheduled row on the writer, retaining its bytes.
            let stopped = self.retire_scheduled_recording(id).await?;
            if stopped.is_none() {
                // The scheduler may have claimed between the first signal
                // and the conditional write. Its worker now owns the Stop.
                signal_worker();
            }
            stopped
        };
        if let Some(job) = stopped {
            self.retain_stopped_media(&job).await?;
        }
        #[cfg(feature = "test-support")]
        state.observe_operation(id, "stop request processed");
        Ok(())
    }
    pub async fn recording_jobs(&self) -> Result<Vec<Job>, Error> {
        let mut jobs = self.services().read(|store| store.recording_jobs()).await?;
        let services = self.services();
        jobs = self
            .services()
            .spawn_blocking(move || {
                for job in &mut jobs {
                    if job.status == Status::Recording {
                        job.bytes = std::fs::symlink_metadata(path(&services, job.id, true))
                            .ok()
                            .filter(|m| m.is_file() && !m.file_type().is_symlink())
                            .map_or(0, |m| m.len());
                        if job.bytes > 0 {
                            job.message = "Recording started".into();
                        }
                    }
                }
                jobs
            })
            .await
            .map_err(|_| Error::unavailable("Recordings unavailable"))?;
        for job in &mut jobs {
            if job.status.active()
                && self
                    .recordings
                    .shared()
                    .lock()
                    .finalization_errors
                    .contains(&job.id)
            {
                job.message =
                    "Recording state could not be saved; check storage and restart to recover"
                        .into();
            }
        }
        Ok(jobs)
    }
    #[cfg(test)]
    async fn recording_playback_checkpoint(&self, stage: &'static str) {
        let held = {
            let mut completion = self.recordings.shared().playback_completion.lock().unwrap();
            if completion
                .as_ref()
                .is_some_and(|(expected, _, _)| *expected == stage)
            {
                completion.take()
            } else {
                None
            }
        };
        if let Some((_, arrived, release)) = held {
            let _ = arrived.send(());
            let _ = release.await;
        }
    }
    /// Whether to tell the viewer, this once, that the upgrade removed the
    /// scheduled recordings and repeating rules an earlier version kept.
    pub async fn announce_retired_recordings(&self) -> Result<bool, Error> {
        Ok(self
            .services()
            .call(|store| store.announce_retired_recordings())
            .await?)
    }
    /// The canceled schedules, read-only, until the viewer has seen them.
    pub async fn retired_recording_schedules(
        &self,
    ) -> Result<Vec<iptv_core::recording::RetiredSchedule>, Error> {
        Ok(self
            .services()
            .read(|store| store.retired_recording_schedules())
            .await?)
    }
    pub async fn dismiss_retired_recording_schedules(&self) -> Result<(), Error> {
        Ok(self
            .services()
            .call(|store| store.dismiss_retired_recording_schedules())
            .await?)
    }
    pub async fn open_recording(&self, id: JobId) -> Result<PlaySource, Error> {
        self.activate_recording(self.prepare_recording(id).await?)
    }

    pub async fn prepare_recording(&self, id: JobId) -> Result<PreparedRecording, Error> {
        let services = self.services();
        let media_operation = Arc::clone(&self.recordings.shared().media_ops)
            .lock_owned()
            .await;
        let (file, target) = self.recording_file_with_target(id).await?;
        let relay = services
            .spawn(async move { iptv_net::recording_file::RecordingFile::start(file) })
            .await
            .map_err(|_| Error::unavailable("Recording unavailable"))?
            .map_err(|_| Error::unavailable("Recording unavailable"))?;
        #[cfg(test)]
        self.recording_playback_checkpoint("relay").await;
        // A filesystem/relay await must not extend the PIN grant or old owner.
        // Keep the unaccepted relay local so rejection closes its capability.
        self.require_recording_playback(&target)?;
        Ok(PreparedRecording {
            id,
            relay,
            target,
            services,
            _media_operation: media_operation,
        })
    }

    /// Replace the previous recording capability only at player handoff.
    pub fn activate_recording(&self, prepared: PreparedRecording) -> Result<PlaySource, Error> {
        let services = self.services();
        if !prepared.services.is_current()
            || !Arc::ptr_eq(services.service(), prepared.services.service())
            || services.epoch() != prepared.services.epoch()
        {
            return Err(Error::unavailable("Recording unavailable"));
        }
        self.require_recording_playback(&prepared.target)?;
        let mut source = PlaySource::new(prepared.relay.url.clone());
        source.public_only = false;
        *self
            .recordings
            .shared()
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((prepared.id, prepared.relay));
        Ok(source)
    }
    pub async fn recording_progress_points(
        &self,
    ) -> Result<Vec<(JobId, iptv_core::on_demand::Progress)>, Error> {
        Ok(self
            .services()
            .read(|store| store.recording_progress_points())
            .await?)
    }
    pub async fn recording_progress(
        &self,
        id: JobId,
    ) -> Result<iptv_core::on_demand::Progress, Error> {
        Ok(self
            .services()
            .call(move |store| store.recording_progress(id))
            .await?)
    }
    /// Only the active file capability may update its progress. Queues in FIFO
    /// order before returning, including the final write during UI disposal.
    pub fn save_recording_progress(
        &self,
        id: JobId,
        source: &PlaySource,
        point: iptv_core::on_demand::Progress,
    ) {
        let playback = self
            .recordings
            .shared()
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if playback
            .as_ref()
            .is_some_and(|(playing, relay)| *playing == id && relay.url == source.url)
        {
            drop(
                self.services()
                    .call(move |store| store.save_recording_progress(id, point, now())),
            );
        }
    }
    pub fn close_recording_playback(&self) {
        self.recordings
            .shared()
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
    pub async fn recording_file(&self, id: JobId) -> Result<PathBuf, Error> {
        self.recording_file_with_target(id)
            .await
            .map(|(file, _)| file)
    }
    fn require_recording_playback(
        &self,
        target: &iptv_core::parental::Target,
    ) -> Result<(), Error> {
        if !self.services().is_current() || !self.parental_allowed(target) {
            return Err(Error::unavailable(
                "Unlock this recording with the parental PIN",
            ));
        }
        Ok(())
    }
    async fn recording_file_with_target(
        &self,
        id: JobId,
    ) -> Result<(PathBuf, iptv_core::parental::Target), Error> {
        let job = self
            .services()
            .read(move |store| store.recording_job(id))
            .await?
            .ok_or_else(|| Error::unavailable("Recording unavailable"))?;
        let target = iptv_core::parental::Target::recording(&job.request);
        self.parental_check(&target)
            .await
            .map_err(|_| Error::unavailable("Unlock this recording with the parental PIN"))?;
        if !matches!(job.status, Status::Completed | Status::Partial) || job.bytes == 0 {
            return Err(Error::unavailable("This recording has no playable media"));
        }
        let services = self.services();
        let file = self
            .services()
            .spawn_blocking(move || retained_media(&services, id, job.status == Status::Partial))
            .await
            .map_err(|_| Error::unavailable("Recording unavailable"))?
            .map(|(file, _)| file)
            .ok_or_else(|| Error::unavailable("The recording file is missing"))?;
        #[cfg(test)]
        self.recording_playback_checkpoint("file").await;
        self.require_recording_playback(&target)?;
        Ok((file, target))
    }
    pub async fn delete_recording(&self, id: JobId) -> Result<(), Error> {
        // Admission and deletion stay mutually exclusive across store/file awaits.
        // Cancellation drops this guard too, so a failed operation cannot strand it.
        let _operation = self.recordings.shared().media_ops.lock().await;
        if self
            .recordings
            .shared()
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(playing, _)| *playing == id)
        {
            return Err(Error::unavailable(
                "Stop playback before deleting this recording",
            ));
        }
        let job = self
            .services()
            .read(move |store| store.recording_job(id))
            .await?
            .ok_or_else(|| Error::unavailable("Recording unavailable"))?;
        if job.status.active() {
            return Err(Error::unavailable("Stop or cancel this recording first"));
        }
        let services = self.services();
        self.services()
            .spawn_blocking(move || {
                for partial in [false, true] {
                    match std::fs::remove_file(path(&services, id, partial)) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => return Err(Error::unavailable("Recording could not be deleted")),
                    }
                }
                Ok(())
            })
            .await
            .map_err(|_| Error::unavailable("Recording could not be deleted"))??;
        self.services()
            .call(move |store| store.remove_recording(id))
            .await?;
        Ok(())
    }
}

/// Applies the current streams-at-once setting to the admission limits now,
/// where a settings change does it on a spawned task: for tests that must
/// not race that task.
#[cfg(all(test, feature = "native"))]
impl Runtime {
    pub(crate) async fn apply_stream_limits(&self) {
        refresh_accounts(&self.services(), self.recordings.shared())
            .await
            .unwrap();
    }
}

async fn refresh_accounts(
    services: &Services,
    state: &State,
) -> Result<(), crate::model::StoreError> {
    #[cfg(all(test, feature = "test-support"))]
    let pause = state.account_refresh.lock().unwrap().take();
    let sources = services
        .read(move |store| {
            #[cfg(all(test, feature = "test-support"))]
            if let Some(pause) = pause {
                pause.pause();
            }
            store
                .sources()?
                .into_iter()
                .map(|source| {
                    let Some(stored) = store.source(source.id)? else {
                        return Ok(None);
                    };
                    let incarnation = store.source_incarnation(source.id)?;
                    Ok(Some((stored, incarnation)))
                })
                .collect::<iptv_store_sqlite::Result<Vec<_>>>()
        })
        .await?;
    let settings = services.settings();
    let mut data = state.lock();
    let previous_accounts = std::mem::take(&mut data.accounts);
    let previous_incarnations = std::mem::take(&mut data.source_incarnations);
    data.limits.clear();
    data.scopes.clear();
    for (source, incarnation) in sources.into_iter().flatten() {
        let account = account(&source.source.config);
        if previous_incarnations
            .get(&source.id.0)
            .is_some_and(|old| old != &incarnation)
            || previous_accounts
                .get(&source.id.0)
                .is_some_and(|old| old != &account)
        {
            data.provider_limits.remove(&source.id.0);
        }
        let limit = connection_limit(&settings, data.provider_limits.get(&source.id.0).copied());
        data.scopes.insert(
            source.id.0,
            (incarnation.clone(), source.source.config.clone()),
        );
        data.accounts.insert(source.id.0, account);
        data.source_incarnations.insert(source.id.0, incarnation);
        data.limits.insert(source.id.0, limit);
    }
    let current = data
        .accounts
        .keys()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    data.provider_limits
        .retain(|source, _| current.contains(source));
    Ok(())
}

/// The streams at once a playlist allows (#482): the number chosen in
/// Settings, or with Automatic the allowance its provider reports, else
/// [`DEFAULT_STREAMS`].
pub(crate) fn connection_limit(settings: &iptv_settings::Settings, observed: Option<u32>) -> u32 {
    let chosen = settings.int(
        iptv_settings::keys::PLAYLISTS_MAX_CONNECTIONS,
        &iptv_settings::Target::Global,
    );
    if chosen > 0 {
        return chosen.clamp(1, 20) as u32;
    }
    observed
        .filter(|limit| *limit > 0)
        .unwrap_or(DEFAULT_STREAMS)
}

/// Automatic's streams at once for a provider that reports none (an M3U
/// playlist, a portal): multiview's second tile, or a second window.
pub(crate) const DEFAULT_STREAMS: u32 = 2;
async fn transition(
    services: &Services,
    job: &Job,
    to: Status,
    bytes: u64,
    message: &'static str,
) -> completion::Transition {
    completion::retry(
        services,
        completion::RecordingOperation::Transition {
            id: job.id,
            from: job.status,
            to,
            bytes,
            message,
        },
    )
    .await
}

async fn recover_media(services: &Services, job: &Job) -> completion::Transition {
    if let Some(result) = completion::recover(services, job.id).await {
        return result;
    }
    let p = path(services, job.id, true);
    let complete = path(services, job.id, false);
    let files = services.clone();
    let id = job.id;
    let bytes = services
        .spawn_blocking(move || {
            let _ = finalize_name(&p, &complete);
            retained_media(&files, id, true).map_or(0, |(_, bytes)| bytes)
        })
        .await
        .unwrap_or(0);
    if job.status == Status::Partial && bytes > 0 && job.bytes == bytes {
        return completion::Transition::Applied;
    }
    // A capture the retirement of scheduled recording marked partial records
    // its size only now; a partial without media cannot be played.
    let result = transition(
        services,
        job,
        if bytes > 0 {
            Status::Partial
        } else {
            Status::Failed
        },
        bytes,
        "Interrupted when the app closed",
    )
    .await;
    // An unreconciled active row can become partial or failed after its
    // window elapsed. A receipt replay already has a known outcome.
    completion::report_failure(
        services,
        result,
        (job.status == Status::Recording).then_some(crate::RecordingFailure::Unexpected),
    )
}
async fn finish_unstarted(
    services: &Services,
    job: &Job,
    status: Status,
    message: &'static str,
) -> completion::Transition {
    let result = if job.bytes > 0 {
        recover_media(services, job).await
    } else {
        transition(services, job, status, 0, message).await
    };
    completion::report_failure(services, result, Some(crate::RecordingFailure::Unexpected))
}

async fn recover(services: &Services) -> Result<(), crate::model::StoreError> {
    for job in services.read(|store| store.recording_jobs()).await? {
        if completion::recover(services, job.id).await.is_some() {
            continue;
        }
        if job.status == Status::Recording && job.request.end > now() {
            let partial = path(services, job.id, true);
            let bytes = services
                .spawn_blocking(move || {
                    std::fs::symlink_metadata(partial)
                        .ok()
                        .filter(|m| m.is_file() && !m.file_type().is_symlink())
                        .map_or(0, |m| m.len() / 188 * 188)
                })
                .await
                .unwrap_or(0);
            transition(
                services,
                &job,
                Status::Scheduled,
                bytes,
                "Resuming interrupted recording",
            )
            .await;
        } else if matches!(job.status, Status::Recording | Status::Partial) {
            recover_media(services, &job).await;
        } else if job.status == Status::Scheduled && job.request.end <= now() {
            finish_unstarted(
                services,
                &job,
                Status::Missed,
                "The recording window elapsed while the host was unavailable",
            )
            .await;
        }
    }
    Ok(())
}
async fn run(services: Services, state: Arc<State>, shutdown: CancelToken) {
    state.lock().finalization_errors.clear();
    // Take the observer once so a replacement host cannot complete this run's trace.
    #[cfg(test)]
    let recovery = state.startup_recovery.lock().unwrap().take();
    let mut retry = Duration::from_millis(250);
    loop {
        if !services.is_current() || shutdown.is_canceled() {
            return;
        }
        state.set_shutdown_phase(ShutdownPhase::StartupRecover);
        let recovered = tokio::select! {
            biased;
            _ = shutdown.canceled() => return,
            result = recover(&services) => result.is_ok(),
        };
        #[cfg(test)]
        if let Some(observer) = &recovery {
            let _ = observer.send(recovered);
        }
        if recovered {
            state.set_shutdown_phase(ShutdownPhase::StartupRefreshAccounts);
            tokio::select! {
                biased;
                _ = shutdown.canceled() => return,
                result = refresh_accounts(&services, &state) => {
                    if result.is_ok() {
                        break;
                    }
                }
            }
        }
        state.set_shutdown_phase(ShutdownPhase::StartupRetryWait);
        tokio::select! {
            _ = shutdown.canceled() => return,
            _ = tokio::time::sleep(retry) => {},
        }
        retry = (retry * 2).min(Duration::from_secs(5));
    }
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        state.set_shutdown_phase(ShutdownPhase::RetiringUnusedInputs);
        state.retire_unused().await;
        if !services.is_current() || shutdown.is_canceled() {
            shutdown.cancel();
            state.set_shutdown_phase(ShutdownPhase::JoiningActiveTasks);
            while tasks.join_next().await.is_some() {}
            state.set_shutdown_phase(ShutdownPhase::RetiringUnusedInputsAtShutdown);
            state.retire_unused().await;
            break;
        }
        state.set_shutdown_phase(ShutdownPhase::RefreshAccounts);
        let accounts = tokio::select! {
            biased;
            _ = shutdown.canceled() => continue,
            result = refresh_accounts(&services, &state) => result,
        };
        if accounts.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        }
        let revision = state.lock().intent_revision;
        state.set_shutdown_phase(ShutdownPhase::ReadRecordingJobs);
        let jobs = tokio::select! {
            biased;
            _ = shutdown.canceled() => continue,
            jobs = async {
                let jobs = services.read(|store| store.recording_jobs()).await;
                #[cfg(feature = "test-support")]
                if !state.lock().ready {
                    crate::boundary_delay::wait("recording_startup", "jobs", None).await;
                }
                jobs
            } => jobs,
        };
        let Ok(jobs) = jobs else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        {
            let mut data = state.lock();
            if data.intent_revision != revision {
                continue;
            }
            data.jobs = jobs.clone();
            if !data.ready {
                data.ready = true;
                state.job_list_ready.notify_waiters();
            }
        }
        state.set_shutdown_phase(ShutdownPhase::PublishSchedule);
        if !state.publish_schedule(&services, revision, false) {
            continue;
        }
        #[cfg(test)]
        state.changed.notify_all();
        state.set_shutdown_phase(ShutdownPhase::ProcessingJobs);
        for mut job in jobs {
            if state.lock().finalization_errors.contains(&job.id) {
                continue;
            }
            if job.status == Status::Recording && !state.lock().active.contains_key(&job.id) {
                if !state.lock().finalization_errors.contains(&job.id)
                    && matches!(
                        recover_media(&services, &job).await,
                        completion::Transition::Failed
                    )
                {
                    state.lock().finalization_errors.insert(job.id);
                }
                continue;
            }
            if job.status != Status::Scheduled || job.request.start > now() {
                continue;
            }
            if job.request.end <= now() {
                if matches!(
                    finish_unstarted(
                        &services,
                        &job,
                        Status::Missed,
                        "The scheduled recording window was missed"
                    )
                    .await,
                    completion::Transition::Failed
                ) {
                    state.lock().finalization_errors.insert(job.id);
                }
                continue;
            }
            let stop = CancelToken::new();
            let reserved = {
                let mut data = state.lock();
                if shutdown.is_canceled() {
                    break;
                }
                if data.active.len() >= 4 || !data.recording_capacity(&job.request) {
                    false
                } else {
                    let mut lease = data.lease(job.request.source);
                    lease.input = data.shared_for(job.request.source, &job.request.channel);
                    data.active.insert(job.id, (lease, stop.clone()));
                    true
                }
            };
            if !reserved {
                if matches!(
                    finish_unstarted(
                        &services,
                        &job,
                        Status::Failed,
                        "No provider connection available; check Streams at once"
                    )
                    .await,
                    completion::Transition::Failed
                ) {
                    state.lock().finalization_errors.insert(job.id);
                }
                continue;
            }
            let id = job.id;
            let claim = job.clone();
            match services
                .call(move |store| store.claim_recording(&claim))
                .await
            {
                Ok(true) => {}
                _ => {
                    state.lock().active.remove(&id);
                    continue;
                }
            }
            #[cfg(feature = "test-support")]
            state.observe_operation(job.id, "recording claimed");
            job.status = Status::Recording;
            let services = services.clone();
            let state = state.clone();
            let shutdown = shutdown.clone();
            tasks.spawn(async move {
                struct Release(Arc<State>, JobId);
                impl Drop for Release {
                    fn drop(&mut self) {
                        let mut data = self.0.lock();
                        data.active.remove(&self.1);
                        data.stop_reasons.remove(&self.1);
                    }
                }
                let _release = Release(state.clone(), job.id);
                record(&services, &state, &job, &stop, &shutdown).await;
            });
        }
        state.set_shutdown_phase(ShutdownPhase::IdleWait);
        tokio::select! {
            _ = shutdown.canceled() => {},
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
        }
    }
}

struct Resolved {
    source: PlaySource,
    identity: iptv_core::live::Identity,
    config: SourceConfig,
}

async fn resolve(
    services: &Services,
    state: &State,
    job: &Job,
    stop: &CancelToken,
) -> Result<Resolved, &'static str> {
    let (source, channel) = (
        SourceId(job.request.source),
        ContentId::from_stored(job.request.channel.clone()),
    );
    let id = job.id;
    let (source, channel, incarnation) = services
        .read(move |store| {
            if !store.source_policy(source)?.enabled {
                return Err(iptv_store_sqlite::StoreError::Unavailable(
                    "Playlist disabled",
                ));
            }
            let result = (
                store.source(source)?,
                store.channel(source, &channel)?,
                store.source_incarnation(source)?,
            );
            if !store.recording_source_is_current(id)? {
                return Err(iptv_store_sqlite::StoreError::Unavailable(
                    "Playlist unavailable",
                ));
            }
            Ok(result)
        })
        .await
        .map_err(|_| "Channel unavailable")?;
    let source = source.ok_or("Playlist unavailable")?;
    // This job was durably admitted (and conditionally claimed) before capture.
    // A viewing relock cannot revoke accepted recording intent. Source/channel
    // availability and original incarnation still gate every provider resolution.
    let channel = channel.ok_or("Channel unavailable")?.channel;
    let mut context = state
        .contexts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&job.request.source)
        .filter(|entry| entry.config == source.source.config)
        .map(|entry| entry.value.clone())
        .or_else(|| crate::playback::stored_context(&source.source.config));
    if context.is_none()
        && let SourceConfig::Stalker(credentials) = &source.source.config
    {
        let client = services
            .network_client()
            .map_err(|_| "Network unavailable")?;
        let session = iptv_import::stalker_session(&client, credentials, stop)
            .await
            .map_err(|_| "Portal authentication unavailable")?;
        context = Some(iptv_guide::playback::PlaybackContext::stalker(session));
    }
    let resolution = iptv_guide::playback::resolve(
        context.as_ref(),
        &channel,
        None,
        crate::playback::clock(now(), None),
    );
    let mut stream = match resolution {
        iptv_guide::playback::Resolution::Play(source) => source,
        iptv_guide::playback::Resolution::StalkerLink(link) => {
            let iptv_guide::playback::StalkerLink {
                session: mut portal,
                cmd,
                channel_headers,
            } = *link;
            let client = services
                .network_client()
                .map_err(|_| "Network unavailable")?;
            let url = iptv_import::stalker_link(&client, &mut portal, &cmd, false, stop)
                .await
                .map_err(|_| "Portal stream unavailable")?;
            iptv_guide::playback::StalkerLink::source(&portal, url, &channel_headers)
        }
        _ => return Err("Refresh the playlist before recording this channel"),
    };
    let config = crate::settings::network_config(&services.settings());
    stream.default_header("User-Agent", &config.user_agent);
    let config = source.source.config;
    let expected_config = config.clone();
    let expected_incarnation = incarnation.clone();
    let expected_channel = channel.clone();
    let source_id = SourceId(job.request.source);
    let current = services
        .read(move |store| {
            Ok(store.recording_source_is_current(id)?
                && store.source_policy(source_id)?.enabled
                && store.source_incarnation(source_id)? == expected_incarnation
                && store
                    .source(source_id)?
                    .is_some_and(|source| source.source.config == expected_config)
                && store
                    .channel(source_id, &expected_channel.id)?
                    .is_some_and(|current| current.channel == expected_channel))
        })
        .await
        .map_err(|_| "Playlist unavailable")?;
    stream.allow_https_downgrade = services.settings().bool(
        iptv_settings::keys::PLAYLISTS_ALLOW_HTTPS_DOWNGRADE,
        &iptv_settings::Target::Global,
    );
    if !current {
        return Err("Playlist unavailable");
    }
    Ok(Resolved {
        source: stream,
        identity: iptv_core::live::Identity {
            source: source_id.0,
            incarnation,
            channel: job.request.channel.clone(),
        },
        config,
    })
}

async fn record(
    services: &Services,
    state: &State,
    job: &Job,
    stop: &CancelToken,
    shutdown: &CancelToken,
) {
    // A cold sticky service can recover a pending job while the TV is
    // already off. There will be no new screen-off broadcast for that job.
    let standby_on_claim = if !stop.is_canceled()
        && let Some(standby) = services.ports().recording_standby
        && services.spawn_blocking(standby).await.unwrap_or(false)
    {
        // The platform query ran outside the lock. Recheck the token here
        // to serialize the cancellation with a viewer's Stop or a host stop.
        let _data = state.lock();
        let cancel = !stop.is_canceled();
        if cancel {
            stop.cancel();
        }
        cancel
    } else {
        false
    };
    let partial = path(services, job.id, true);
    let directory = media_directory(services.directory());
    let exclude = services.ports().exclude_from_backup;
    let active: Vec<_> = state.lock().active.keys().copied().collect();
    let prepared = services
        .spawn_blocking(move || -> std::io::Result<()> {
            crate::storage::protect_directory(&directory, exclude)?;
            storage_admission(&directory, &active)?;
            // Advisory only: another process may consume space after this check.
            // ENOSPC during writes still flows through acknowledged finalization.
            if available_space(&directory).is_some_and(|bytes| bytes < 256 * 1024) {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            Ok(())
        })
        .await;
    let mut file = if matches!(prepared, Ok(Ok(()))) {
        iptv_net::recording::CaptureFile::open(&partial, MAX_BYTES, true)
            .await
            .ok()
    } else {
        None
    };
    let had_gap = Arc::new(AtomicBool::new(
        job.request.start < now().saturating_sub(5) || job.bytes > 0,
    ));
    let gap = had_gap.clone();
    let result = async {
        let Some(file) = file.as_mut() else {
            return Err("Recording storage unavailable");
        };
        let mut retry = Duration::from_secs(1);
        let mut capture = iptv_net::recording::CaptureState::default();
        loop {
            let resolved = match resolve(services, state, job, stop).await {
                Ok(source) => source,
                Err(_) => {
                    state.detach_capture(job.id);
                    state.retire_unused().await;
                    gap.store(true, Ordering::SeqCst);
                    tokio::time::sleep(retry).await;
                    retry = (retry * 2).min(Duration::from_secs(15));
                    continue;
                }
            };
            let source = resolved.source;
            let net = crate::native::network::adapter_config(&crate::settings::network_config(
                &services.settings(),
            ));
            let policy = PlaybackPolicy {
                tunnel: None,
                public_only: source.public_only,
                allow_https_downgrade: source.allow_https_downgrade,
                extra_roots_der: net.extra_roots_der,
                #[cfg(debug_assertions)]
                allow_private_fixture: net.allow_private_fixture,
            };
            let shared = {
                let mut data = state.lock();
                let matching = data
                    .shared_resolved(&resolved.identity, &resolved.config, &source, &policy)
                    .or_else(|| {
                        // Preserve partial/failure if the retained shared owner
                        // ended and no live owner can replace it; playback keeps
                        // its normal retry slot.
                        data.active
                            .get(&job.id)
                            .and_then(|(lease, _)| lease.input.clone())
                            .filter(|incoming| {
                                incoming.identity == resolved.identity
                                    && incoming.config == resolved.config
                                    && incoming.source == source
                                    && incoming.policy == policy
                                    && incoming.input.shared().is_some()
                                    && !incoming.input.is_running()
                            })
                    });
                // Reservation may have retained a different authentication or
                // trust context before resolution. Search every eligible owner
                // before asking for another provider connection.
                if let Some(incoming) = &matching
                    && let Some((lease, _)) = data.active.get_mut(&job.id)
                {
                    lease.input = Some(incoming.clone());
                }
                matching
            };
            let outcome = if let Some(incoming) = shared {
                if !incoming.input.is_running() {
                    return Err(iptv_net::recording::Failure::Network.message());
                }
                // A shared input ending before stop/deadline retains partial
                // media and frees capture's lease for playback's normal retry.
                // An independent capture retry must not strand that viewer.
                return file
                    .capture_shared(incoming.input.shared().expect("shared capture lease"))
                    .await
                    .map_err(|error| error.message());
            } else {
                // A reauthentication/link change or failed incoming stream is
                // never allowed to inherit its sharing discount. A fresh
                // independent request needs its own permitted connection.
                state.detach_capture(job.id);
                state.retire_unused().await;
                {
                    let mut data = state.lock();
                    if let Some((lease, token)) = data.active.remove(&job.id) {
                        let allowed = data.capacity(job.request.source, None);
                        data.active.insert(job.id, (lease, token));
                        if !allowed {
                            return Err("No provider connection available; check Streams at once");
                        }
                    }
                }
                file.capture_stream(&source.url, &source.headers, policy, &mut capture)
                    .await
            };
            match outcome {
                Err(iptv_net::recording::Failure::Network | iptv_net::recording::Failure::Gap) => {
                    gap.store(true, Ordering::SeqCst);
                    tokio::time::sleep(retry).await;
                    retry = (retry * 2).min(Duration::from_secs(15));
                }
                Err(error) => return Err(error.message()),
                Ok(()) => return Ok(()),
            }
        }
    };
    let remaining = job.request.end.saturating_sub(now()).max(0) as u64;
    let outcome = tokio::select! {
        biased;
        _ = stop.canceled() => Ok("Stopped by you"),
        _ = shutdown.canceled() => Err("Interrupted when the app closed"),
        _ = async {
            let limit = tokio::time::Instant::now() + Duration::from_secs(remaining);
            while now() < job.request.end && tokio::time::Instant::now() < limit {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        } => Ok("Recording finished"),
        result = result => result.map(|_| "Recording finished"),
    };
    #[cfg(feature = "test-support")]
    state.observe_operation(
        job.id,
        match outcome {
            Ok("Stopped by you") => "capture stopped by viewer",
            Ok(_) => "capture reached its end",
            Err("Interrupted when the app closed") => "capture interrupted by shutdown",
            Err(_) => "capture ended with failure",
        },
    );
    // The canceled receive future no longer owns file writes. Keep the active
    // reservation until its worker acknowledges drain, sync and descriptor close.
    let outcome = match file {
        Some(file) => {
            if file.finish().await.is_ok() {
                #[cfg(feature = "test-support")]
                state.observe_operation(job.id, "capture worker drained");
                outcome
            } else {
                #[cfg(feature = "test-support")]
                state.observe_operation(job.id, "capture worker drain failed");
                Err("Recording storage unavailable")
            }
        }
        None => {
            #[cfg(feature = "test-support")]
            state.observe_operation(job.id, "capture file unavailable");
            Err("Recording storage unavailable")
        }
    };
    // The host stopped it early (`host::stop_captures`): kept as partial with
    // the reason, also when the recorder's shutdown followed, which would
    // otherwise keep it to resume.
    let host_stop = state.lock().stop_reasons.remove(&job.id);
    let early = host_stop.or(standby_on_claim.then(|| host::EarlyStop::TvOff.reason()));
    let outcome = early.map_or(outcome, Err);
    if shutdown.is_canceled() && state.background() {
        let _change = state.capture_changes.lock().await;
        // Stop can arrive during the spool drain. Once the writer starts
        // parking, Stop waits for the resulting row and retains its bytes.
        if !stop.is_canceled() && job.request.end > now() {
            #[cfg(test)]
            {
                let checkpoint = state.shutdown_requeue.lock().unwrap().take();
                if let Some((arrived, release)) = checkpoint {
                    let _ = arrived.send(());
                    let _ = release.await;
                }
            }
            let bytes = std::fs::symlink_metadata(&partial).map_or(0, |m| m.len() / 188 * 188);
            if matches!(
                transition(
                    services,
                    job,
                    Status::Scheduled,
                    bytes,
                    "Resuming interrupted recording"
                )
                .await,
                completion::Transition::Failed
            ) {
                state.lock().finalization_errors.insert(job.id);
            }
            return;
        }
    }
    let outcome = if outcome.is_ok() && had_gap.load(Ordering::SeqCst) {
        Err("Recording retained with a gap after interruption")
    } else {
        outcome
    };
    // The native host already notifies for each standby/timeout broadcast
    // stop. A viewer's own Stop also requires no background alert.
    let notify = if host_stop.is_some() {
        None
    } else if standby_on_claim {
        Some(crate::RecordingFailure::TvStandby)
    } else {
        (!stop.is_canceled()).then_some(crate::RecordingFailure::Unexpected)
    };
    if matches!(
        completion::finish(services, job, outcome, notify).await,
        completion::Transition::Failed
    ) {
        state.lock().finalization_errors.insert(job.id);
    }
}

/// Retained bytes plus the unfilled part of every active reservation. Active
/// spool bytes are already on disk and must not be counted twice.
fn storage_admission(directory: &Path, active: &[JobId]) -> std::io::Result<()> {
    if library_bytes(directory, active)? > iptv_core::recording::LIBRARY_BYTES {
        return Err(std::io::ErrorKind::StorageFull.into());
    }
    Ok(())
}

/// Before a capture of `seconds` starts under data directory `root`:
/// whether the library's budget and the free space allow it
/// ([`iptv_core::recording::check_space`]). A library not created yet holds
/// nothing; its free space is its data directory's.
fn space_admission(root: &Path, active: &[JobId], seconds: i64) -> Result<(), Error> {
    let directory = media_directory(root);
    let library = match library_bytes(&directory, active) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => return Err(Error::unavailable("Recording storage unavailable")),
    };
    let free = available_space(&directory).or_else(|| available_space(root));
    iptv_core::recording::check_space(seconds, library, free)
        .map_err(Error::from_recording_space_refusal)
}

/// What the library at `directory` holds and reserves ([`storage_admission`]).
fn library_bytes(directory: &Path, active: &[JobId]) -> std::io::Result<u64> {
    let mut total = 0u64;
    let mut remaining = active
        .iter()
        .map(|id| (*id, MAX_BYTES))
        .collect::<HashMap<_, _>>();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let metadata = entry.path().symlink_metadata()?;
        total = total.saturating_add(metadata.len());
        if let Some(id) = entry
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<i64>().ok())
            && entry
                .path()
                .extension()
                .is_some_and(|s| s == "part" || s == "ts")
            && let Some(reserved) = remaining.get_mut(&JobId(id))
        {
            *reserved = reserved.saturating_sub(metadata.len());
        }
    }
    Ok(remaining
        .values()
        .fold(total, |total, bytes| total.saturating_add(*bytes)))
}

/// Free bytes available to the application's storage user, when queryable.
#[cfg(unix)]
fn available_space(directory: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(directory.as_os_str().as_bytes()).ok()?;
    let mut space = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated; the out pointer is valid and read only when
    // statvfs reports success, which initializes the entire structure.
    let status = unsafe { libc::statvfs(path.as_ptr(), space.as_mut_ptr()) };
    if status != 0 {
        return None;
    }
    // SAFETY: successful statvfs initialized space above.
    let space = unsafe { space.assume_init() };
    Some(
        (u128::from(space.f_bavail).saturating_mul(u128::from(space.f_frsize)))
            .min(u128::from(u64::MAX)) as u64,
    )
}
#[cfg(windows)]
fn available_space(directory: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }

    // A mapped directory can be listable while one of its parent components
    // cannot be queried for the normalized path.
    let normalized = directory.canonicalize().ok();
    let directory = normalized.as_deref().unwrap_or(directory);
    let mut path: Vec<_> = directory.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return None;
    }
    // UNC roots require a trailing separator. This is a directory on every path.
    if path.last() != Some(&u16::from(b'\\')) {
        path.push(u16::from(b'\\'));
    }
    path.push(0);
    let mut available = 0;
    // SAFETY: the path has exactly one terminating NUL. The caller's
    // free-space output is writable and the remaining outputs are optional.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, null_mut(), null_mut()) };
    (ok != 0).then_some(available)
}

#[cfg(not(any(unix, windows)))]
fn available_space(_: &Path) -> Option<u64> {
    None
}
