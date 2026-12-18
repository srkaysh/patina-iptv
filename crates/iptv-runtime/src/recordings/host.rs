//! Native recording ownership is deliberately outside an application engine.
//! Android can destroy its NSH root while the foreground service retains this
//! host. A process-wide storage lock excludes every competing process.
use super::*;
use crate::store_service::Service;
use std::sync::OnceLock;

static ACTIVATION: Mutex<()> = Mutex::new(());
pub(crate) fn activate_storage(ports: &crate::Ports) -> Result<(), crate::backup::StartupError> {
    let _guard = ACTIVATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if crate::backup::is_pending(&ports.directory) && !stop_background_host(&ports.directory) {
        return Err(crate::backup::StartupError {
            error: iptv_core::message::key(
                "Recording host did not close; restart Patina before restoring",
            )
            .into(),
            fatal: true,
        });
    }
    crate::backup::startup(ports)
}

static HOSTS: OnceLock<Mutex<HashMap<PathBuf, Arc<State>>>> = OnceLock::new();
fn hosts() -> &'static Mutex<HashMap<PathBuf, Arc<State>>> {
    HOSTS.get_or_init(Mutex::default)
}
#[cfg(feature = "test-support")]
pub(crate) fn original_player_source(directory: &Path, url: &str) -> Option<PlaySource> {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned()?;
    state.original_player_source(url)
}

/// Statuses in the registered host snapshot read by the channel menu.
/// An absent host is distinct from a host with no active jobs.
#[cfg(feature = "test-support")]
pub fn active_statuses(directory: &Path) -> Option<Vec<Status>> {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned()?;
    Some(
        state
            .lock()
            .jobs
            .iter()
            .map(|job| job.status)
            .filter(|status| status.active())
            .collect(),
    )
}

/// Synthetic diagnostics for a registered native background recording host only.
/// Returns no entries for an unregistered/non-background owner. Native plus
/// `test-support` only: fixed phase names and job identities, no provider data.
#[cfg(feature = "test-support")]
pub fn operation_history(directory: &Path) -> Vec<OperationObservation> {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned();
    state.map_or_else(Vec::new, |state| {
        state
            .operation_history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .iter()
            .cloned()
            .collect()
    })
}

#[cfg(feature = "test-support")]
pub(super) fn observe_operation(services: &Services, job: JobId, phase: &'static str) {
    // A foreground-only State is not the host registered under this directory.
    if !services.ports().background_recordings {
        return;
    }
    let directory = services.directory();
    if let Some(state) = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned()
    {
        state.observe_operation(job, phase);
    }
}

pub(crate) fn acquire(ports: &crate::Ports) -> Arc<State> {
    if !ports.background_recordings {
        return Arc::default();
    }
    let mut hosts = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A running UI and a restarted OS service must always share one account
    // budget and playback capability. Keep this identity even after shutdown.
    if crate::backup::is_pending(&ports.directory)
        && let Some(previous) = hosts.get(&ports.directory)
    {
        previous.stop();
    }
    hosts
        .entry(ports.directory.clone())
        .or_insert_with(|| {
            let state = Arc::new(State::default());
            *state
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Service::shared(ports.clone()));
            state
        })
        .clone()
}
impl State {
    pub(crate) fn background(&self) -> bool {
        self.host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
    pub(crate) fn detach_ui(&self) {
        self.cancel_all_preparations();
        let mut data = self.lock();
        data.viewers.clear();
        data.suspended_viewers.clear();
        drop(data);
        self.playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if !self.background() {
            self.stop();
        }
    }
    fn start(self: &Arc<Self>, ui: Option<&Services>) -> bool {
        // The execution gate serializes UI restart, alarm restart and shutdown.
        // A run keeps its own cancellation token until all captures have joined
        // and its writer/reader handles have been released.
        let mut execution = self.execution();
        if execution.started && !self.lock().stopped {
            return !execution.shutdown.is_canceled();
        }
        let mut host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if execution.started
            && let Some(previous) = host.as_ref()
        {
            let ports = previous.accept().ports().clone();
            *host = Some(Service::shared(ports));
        }
        let services = if let Some(host) = host.as_ref() {
            host.begin();
            let services = host.accept();
            if let Some(ui) = ui {
                *services
                    .shared_settings()
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ui.settings());
            } else if let Ok(text) =
                std::fs::read_to_string(services.directory().join("settings.json"))
                && let Ok((settings, _)) = iptv_settings::Settings::from_json(&text)
            {
                *services
                    .shared_settings()
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(settings));
            }
            services
        } else {
            ui.expect("application recording services").clone()
        };
        if !services.tasks_ready() {
            return false;
        }
        drop(host);
        let shutdown = CancelToken::new();
        execution.started = true;
        execution.generation += 1;
        let generation = execution.generation;
        execution.shutdown = shutdown.clone();
        {
            let mut data = self.lock();
            data.stopped = false;
            data.ready = false;
            // A new native run tells the host afresh.
            data.published_schedule = None;
            data.shutdown_phase = ShutdownPhase::Starting;
        }
        let state = self.clone();
        // The recording service runs until the app closes: long-lived, so
        // its task takes no token in the work ledger.
        let _long_lived = iptv_import::work_ledger::long_lived_scope("recordings.host");
        services.clone().spawn(async move {
            run(services.clone(), state.clone(), shutdown).await;
            state.set_shutdown_phase(ShutdownPhase::RetiringService);
            let closed = if state.background() {
                let map_phase = |phase| match phase {
                    crate::store_service::RetirePhase::Writer => {
                        ShutdownPhase::RetiringServiceWriterBarrier
                    }
                    crate::store_service::RetirePhase::Reader => {
                        ShutdownPhase::RetiringServiceReaderBarrier
                    }
                    crate::store_service::RetirePhase::Analysis => {
                        ShutdownPhase::RetiringServiceAnalysisBarrier
                    }
                    crate::store_service::RetirePhase::Retire => {
                        ShutdownPhase::RetiringServiceRetire
                    }
                };
                let retiring = services.clone();
                let phase_state = state.clone();
                services
                    .spawn_blocking(move || {
                        retiring.service_retire_with_phase(|phase| {
                            phase_state.set_shutdown_phase(map_phase(phase));
                        })
                    })
                    .await
                    // If the OS refuses another worker, the existing store
                    // lanes can still drain from this task.
                    .unwrap_or_else(|_| {
                        services.service_retire_with_phase(|phase| {
                            state.set_shutdown_phase(map_phase(phase));
                        })
                    })
            } else {
                true
            };
            let mut data = state.lock();
            data.stopped = closed;
            if closed {
                data.completed_run = generation;
                data.shutdown_phase = ShutdownPhase::Completed;
            } else {
                data.shutdown_phase = ShutdownPhase::ServiceRetireFailed;
            }
            drop(data);
            state.changed.notify_all();
        });
        true
    }
}
impl State {
    fn recording_background(&self) -> crate::model::RecordingBackground {
        use crate::model::RecordingBackground::{Needed, NotNeeded, Unknown};
        let execution = self.execution();
        let data = self.lock();
        if !execution.started || data.stopped || execution.shutdown.is_canceled() {
            NotNeeded
        } else if !data.ready {
            Unknown
        } else if data.jobs.iter().any(|job| job.status.active()) {
            Needed
        } else {
            NotNeeded
        }
    }
}

impl Runtime {
    pub(crate) fn start_recording_host(&self) {
        self.recordings.shared().start(Some(&self.services()));
    }
    /// OS hosts must explicitly stop work before process shutdown/restore.
    /// A capture cut short is recovered by the next host.
    pub fn shutdown_recording_host(&self) -> bool {
        self.recordings.shared().stop()
    }
    /// Stops an idle recorder. Returns `None` if work needs confirmation and
    /// `Some(false)` if the canceled generation has not closed yet.
    pub fn shutdown_recording_host_if_idle(&self) -> Option<bool> {
        let state = self.recordings.shared();
        let generation = state.request_idle_shutdown()?;
        Some(
            state
                .wait_for_shutdown(generation, State::STOP_LIMIT)
                .stopped,
        )
    }
    /// Retires the recording host when the installer is ready to close Patina.
    ///
    /// Returns `None` if recording needs to continue or work arrived during
    /// retirement, `Some(false)` if shutdown has not completed, and
    /// `Some(true)` when the installer may proceed.
    pub fn shutdown_recording_host_for_update(&self) -> Option<bool> {
        if self.recording_background_needed() {
            return None;
        }
        let stopped = self.shutdown_recording_host_if_idle()?;
        if stopped && self.recording_background_needed() {
            self.start_recordings();
            return None;
        }
        Some(stopped)
    }
    /// [`stop_captures`] for this runtime's recordings.
    pub fn stop_captures(&self, why: EarlyStop) -> usize {
        self.recordings.shared().stop_captures(why)
    }
    /// Asks the recorder to stop when the platform is ending the session.
    pub fn request_recording_host_shutdown(&self) {
        self.recordings.shared().request_shutdown();
    }

    /// Requests shutdown without joining the recorder when no capture has
    /// started and the loaded job list needs no background recording.
    pub fn request_recording_host_shutdown_if_idle(&self) -> bool {
        self.recordings.shared().request_idle_shutdown().is_some()
    }

    /// Reports whether the recorder has read its jobs and needs to keep running.
    pub fn recording_background(&self) -> crate::model::RecordingBackground {
        self.recordings.shared().recording_background()
    }

    /// Allows a starting recorder up to three seconds to load its job list.
    pub async fn wait_for_recording_background(&self) -> crate::model::RecordingBackground {
        use crate::model::RecordingBackground::Unknown;
        let status = self.recording_background();
        if status != Unknown {
            return status;
        }
        let state = self.recordings.shared().clone();
        self.services()
            .spawn(async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let ready = state.job_list_ready.notified();
                        tokio::pin!(ready);
                        ready.as_mut().enable();
                        let status = state.recording_background();
                        if status != Unknown {
                            return status;
                        }
                        ready.await;
                    }
                })
                .await
                .unwrap_or(Unknown)
            })
            .await
            .unwrap_or(Unknown)
    }

    pub fn recording_background_needed(&self) -> bool {
        let data = self.recordings.shared().lock();
        data.jobs.iter().any(|job| job.status.active())
    }
}
/// Start without constructing a UI or a rendered player. Call off the native
/// main thread after installing the platform key broker.
pub fn start_background_host(ports: crate::Ports) -> Result<(), Error> {
    if !ports.background_recordings {
        return Err(Error::unavailable("Background recording is unavailable"));
    }
    crate::backup::lock(&ports.directory)
        .map_err(|_| Error::unavailable("Recording storage already in use"))?;
    // Serialize native restarts with catalog activation and handle closure.
    let _activation = ACTIVATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = acquire(&ports);
    if !state.execution().started || crate::backup::is_pending(&ports.directory) {
        crate::backup::startup(&ports)
            .map_err(|_| Error::unavailable("Recording storage recovery failed"))?;
    }
    if !state.start(None) {
        return Err(Error::unavailable(
            "Restart Patina before scheduling a recording",
        ));
    }
    Ok(())
}
pub(crate) fn with_stopped_background_host<R>(
    directory: &Path,
    run: impl FnOnce() -> R,
) -> Option<R> {
    let _guard = ACTIVATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    stop_background_host(directory).then(run)
}

/// Diagnostic outcome of stopping a native background recording host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopDiagnostics {
    /// Whether the canceled generation completed shutdown before the timeout.
    pub stopped: bool,
    /// The execution generation canceled by stop (`0` if never started).
    pub canceled_generation: u64,
    /// The highest execution generation marked completed.
    pub completed_generation: u64,
    /// The last recorded shutdown phase of the recording host.
    pub phase: &'static str,
    /// Number of active recording captures still tracked when stop returned.
    pub active_captures: usize,
}

pub fn stop_background_host(directory: &Path) -> bool {
    stop_background_host_with_diagnostics(directory).stopped
}

/// Stops the background recording host for `directory` and returns diagnostic
/// state (canceled/completed generations and last shutdown phase) so a timeout
/// identifies what hung.
pub fn stop_background_host_with_diagnostics(directory: &Path) -> StopDiagnostics {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned();
    match state {
        Some(state) => state.stop_with_diagnostics(),
        None => StopDiagnostics {
            stopped: true,
            canceled_generation: 0,
            completed_generation: 0,
            phase: "not-registered",
            active_captures: 0,
        },
    }
}

/// Why a host stops running captures early ([`stop_captures`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarlyStop {
    /// The TV turned off, and its Low Power Standby cuts the network.
    TvOff,
    /// The operating system's limit on background work was reached
    /// (Android's six hours a day for a data-sync service).
    BackgroundLimit,
}

impl EarlyStop {
    /// The message the recording keeps.
    pub fn reason(self) -> &'static str {
        match self {
            Self::TvOff => "Recording stopped when the TV was turned off",
            Self::BackgroundLimit => {
                "Recording stopped: Android's background time limit was reached"
            }
        }
    }
}

/// Stops every capture running for the data directory `directory`, for
/// `why`: each closes its file and is kept as a partial recording that
/// gives the reason. Returns how many newly started closing.
pub fn stop_captures(directory: &Path, why: EarlyStop) -> usize {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned();
    state.map_or(0, |state| state.stop_captures(why))
}

impl State {
    pub(crate) fn stop_captures(&self, why: EarlyStop) -> usize {
        let mut data = self.lock();
        let running: Vec<_> = data
            .active
            .iter()
            .filter(|(_, (_, stop))| !stop.is_canceled())
            .map(|(id, (_, stop))| (*id, stop.clone()))
            .collect();
        for (id, stop) in &running {
            // The first reason stands: a time limit reached after the TV
            // turned off does not replace why it stopped.
            data.stop_reasons.entry(*id).or_insert(why.reason());
            stop.cancel();
        }
        running.len()
    }
}

/// Called only after native mobile players have closed their connections.
pub fn suspend_viewing(directory: &Path) {
    if let Some(state) = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned()
    {
        state.cancel_all_preparations();
        let mut data = state.lock();
        let viewers = std::mem::take(&mut data.viewers);
        data.suspended_viewers.extend(viewers);
    }
}
/// Reserve the complete returning set before any native player reconnects.
/// If it no longer fits, rendered players stay mounted and emit a retry event.
pub fn resume_viewing(directory: &Path) -> bool {
    let state = hosts()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(directory)
        .cloned();
    let Some(state) = state else { return true };
    let mut data = state.lock();
    let mut wanted: Vec<_> = data
        .suspended_viewers
        .iter()
        .map(|(surface, lease)| (*surface, lease.clone()))
        .collect();
    wanted.sort_by_key(|(surface, _)| *surface);
    let mut restored = Vec::new();
    for (surface, lease) in wanted {
        if !data.capacity_with(
            lease.source,
            Some(surface),
            lease.input.as_ref().map(|input| input.id),
        ) {
            for surface in restored {
                data.viewers.remove(&surface);
            }
            return false;
        }
        data.viewers.insert(surface, lease);
        restored.push(surface);
    }
    data.suspended_viewers.clear();
    true
}
