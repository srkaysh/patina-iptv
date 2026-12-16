//! Host-supplied casting operations and per-owner handoff state.
pub use crate::ExternalPlaybackAuthorization;
use crate::Runtime;
use futures_channel::oneshot;
use iptv_core::{
    cast::{Command, Controls, Error, Receiver, RemoteState, Target},
    playback::PlaySource,
};
use iptv_import::CancelToken;
use std::{
    cell::RefCell,
    future::Future,
    sync::{Arc, Mutex, mpsc},
};

/// Present once the viewer has continued past the firewall commands. It is this
/// computer's state, so it stays out of settings and backups.
pub(crate) const FIREWALL_NOTICE_FILE: &str = "airplay_firewall_notice";

mod pairing;
pub(crate) mod port;
pub use pairing::{PairingPrompt, PairingRequest, pairing_prompt};
pub use port::{
    Admitted, AirPlayMode, Authorization, DiscoveryProgress, GoogleCastMode, NativePort, Port,
    Prepared, Remote, Retirement, Source, SourceFormat, Task,
};

impl port::AuthorizationServices for crate::store_service::Services {}

impl Authorization {
    /// A TV fetching from the provider can keep playing after losing its
    /// connection to Patina. Keep live parental policy on a Patina-owned input.
    pub fn permits_receiver_fetch(&self) -> bool {
        self.grant.permits_receiver_fetch()
    }

    fn services(&self) -> &crate::store_service::Services {
        (&*self.services as &dyn std::any::Any)
            .downcast_ref::<crate::store_service::Services>()
            .expect("Authorization holds store_service::Services")
    }

    /// Drop the pending operation on revocation, including while a LOAD reply is outstanding.
    pub async fn while_current<T>(
        &self,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let mut work = std::pin::pin!(work);
        let services = self.services();
        if !services.tasks_ready() {
            return Err(Error::Unavailable);
        }
        while self.grant.is_current() {
            let deadline = crate::time::Instant::now() + std::time::Duration::from_millis(250);
            if let Ok(result) = services.timeout_at(deadline, work.as_mut()).await {
                return result;
            }
        }
        Err(Error::Denied)
    }
}

fn configured_provider_url(
    authority: &iptv_guide::playback::ResolutionAuthority,
    source: &PlaySource,
) -> bool {
    use iptv_providers::{
        content_url::{same_http_origin, validate},
        model::{SourceConfig, StreamLocator},
        xtream::{DEFAULT_USER_AGENT, normalize_server_url},
    };

    if validate(&source.url).is_err() {
        return false;
    }
    match authority.config() {
        SourceConfig::M3u(config) => {
            source.headers.is_empty() && same_http_origin(config.location.expose(), &source.url)
        }
        SourceConfig::Xtream(config) => {
            let headers_supported = source.headers.is_empty()
                || (matches!(authority.channel().stream, StreamLocator::Xtream { .. })
                    && config
                        .user_agent
                        .as_deref()
                        .is_none_or(|ua| ua.trim().is_empty())
                    && matches!(source.headers.as_slice(), [(name, value)]
                        if name.eq_ignore_ascii_case("User-Agent") && value == DEFAULT_USER_AGENT));
            headers_supported
                && normalize_server_url(&config.server_url)
                    .is_ok_and(|origin| same_http_origin(&origin, &source.url))
        }
        SourceConfig::Stalker(_) | SourceConfig::Emby(_) => false,
    }
}
pub struct Destination {
    pub receiver: Target,
    pub key: String,
    pub authority: iptv_guide::playback::ResolutionAuthority,
}
pub(crate) struct Active {
    pub receiver: Target,
    pub key: String,
    pub authority: iptv_guide::playback::ResolutionAuthority,
    remote: Arc<dyn Remote>,
    failed_polls: u8,
    ticket: u64,
    claim: Box<dyn Send>,
}

// The owner can cancel an admission on teardown even when its UI future is suspended.
pub(crate) struct Worker {
    cancel: CancelToken,
    done: mpsc::Receiver<()>,
}

#[derive(Default)]
pub(crate) struct State {
    active: RefCell<Option<Active>>,
    workers: RefCell<Vec<Worker>>,
    generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// Releasing provider capacity depends on closing the local relay. A receiver that has
/// left the network can take much longer to answer STOP; its owned media ID scopes that command.
async fn retire_abandoned(
    services: &crate::store_service::Services,
    remote: Arc<dyn Remote>,
    claim: Box<dyn Send>,
) -> Result<(), Error> {
    let stopped = remote.retire_checked().await;
    drop(claim);
    drop(services.spawn(async move { remote.command(Command::Stop).await }));
    stopped
}

struct CancelOnDrop(CancelToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// A receiver operation and any explicit stop initiated by the sending host.
#[derive(Clone, Copy, Debug)]
pub struct CastObservation<T = RemoteState> {
    pub result: Result<T, Error>,
    pub viewer_stopped: bool,
}

impl Runtime {
    /// Invalidates outstanding handoffs when a new playback intent replaces them.
    pub fn next_cast_intent(&self) -> u64 {
        let next = self
            .cast
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .wrapping_add(1);
        for worker in self.cast.workers.borrow().iter() {
            worker.cancel.cancel();
        }
        next
    }
    /// Drops a pending cast request: a new intent ticket (a late worker then
    /// finds its own retired), the Cast stream resolution, and the native
    /// cast in flight. Returns the new ticket.
    pub fn cancel_pending_cast(&self) -> u64 {
        let ticket = self.next_cast_intent();
        self.cancel_stream_resolution(crate::model::StreamPurpose::Cast);
        self.cancel_pending_native_cast();
        ticket
    }
    pub fn cast_intent(&self) -> u64 {
        self.cast
            .generation
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn cast_intent_current(&self, ticket: u64) -> bool {
        self.cast_intent() == ticket
    }
    pub fn network_cast_available(&self) -> bool {
        self.services().ports().cast.is_some()
    }
    pub fn cast_available(&self) -> bool {
        self.services().ports().cast.is_some() || self.native_cast_available()
    }
    pub fn native_cast_available(&self) -> bool {
        self.services().ports().native_cast.is_some()
    }
    pub fn native_cast_view(&self) -> Option<u64> {
        self.services()
            .ports()
            .native_cast
            .as_ref()
            .and_then(|port| port.view_id())
    }
    pub fn cancel_pending_native_cast(&self) {
        if let Some(port) = &self.services().ports().native_cast {
            port.cancel_pending();
        }
    }
    pub async fn flush_native_cast(&self) {
        if let Some(port) = &self.services().ports().native_cast {
            port.flush().await;
        }
    }
    /// Whether the viewer has continued past the AirPlay firewall commands.
    pub fn airplay_firewall_acknowledged(&self) -> bool {
        let services = self.services();
        let path = services.directory().join(FIREWALL_NOTICE_FILE);
        services.files().read(&path).is_some()
    }
    pub fn acknowledge_airplay_firewall(&self) {
        let services = self.services();
        let path = services.directory().join(FIREWALL_NOTICE_FILE);
        // A failed write only shows the commands once more.
        drop(services.files().write(path, Vec::new()));
    }
    fn configured_cast_port(&self) -> Result<Arc<dyn Port>, Error> {
        let port = self
            .services()
            .ports()
            .cast
            .clone()
            .ok_or(Error::Unavailable)?;
        let mode = if self.setting_flag(iptv_settings::keys::AIRPLAY_CASTING) {
            AirPlayMode::Enabled
        } else {
            AirPlayMode::Disabled
        };
        port.configure_airplay(mode);
        port.configure_google_cast(
            if self.setting_flag(iptv_settings::keys::CHROMECAST_HTTP_RELAY) {
                GoogleCastMode::HttpRelay
            } else if self.setting_flag(iptv_settings::keys::CHROMECAST_PROVIDER_URL) {
                GoogleCastMode::PreferProvider
            } else {
                GoogleCastMode::PreferStreaming
            },
        );
        Ok(port)
    }

    pub async fn cast_receivers(&self) -> Result<Vec<Receiver>, Error> {
        self.cast_receivers_progressively(|_| {}).await
    }

    /// Scans like [`cast_receivers`](Self::cast_receivers), calling `progress`
    /// on the caller's executor with the receivers found so far.
    pub async fn cast_receivers_progressively(
        &self,
        mut progress: impl FnMut(Vec<Receiver>),
    ) -> Result<Vec<Receiver>, Error> {
        if self.services().ports().cast.is_none() && self.native_cast_available() {
            return Ok(Vec::new());
        }
        let port = self.configured_cast_port()?;
        let (found, mut reports) = tokio::sync::mpsc::unbounded_channel();
        let report: DiscoveryProgress = Box::new(move |receivers| {
            let _ = found.send(receivers);
        });
        let mut scan =
            std::pin::pin!(self.spawn_network(async move { port.discover_progress(report).await }));
        // Deliver reports on this executor; the scan result supersedes them.
        std::future::poll_fn(|cx| {
            while let std::task::Poll::Ready(Some(receivers)) = reports.poll_recv(cx) {
                progress(receivers);
            }
            scan.as_mut().poll(cx)
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
    pub fn cast_last_peer_ip(&self) -> Option<String> {
        self.services()
            .ports()
            .cast
            .as_ref()
            .and_then(|port| port.last_peer_ip())
    }
    pub fn cast_target(&self) -> Option<(Target, String)> {
        self.cast
            .active
            .borrow()
            .as_ref()
            .map(|active| (active.receiver.clone(), active.key.clone()))
    }
    pub fn cast_channel_target(&self) -> Option<iptv_core::live::ChannelTarget> {
        self.cast
            .active
            .borrow()
            .as_ref()
            .map(|active| active.authority.channel_target(active.key.clone()))
    }
    pub fn cast_controls(&self) -> Option<Controls> {
        self.cast
            .active
            .borrow()
            .as_ref()
            .and_then(|active| active.remote.controls())
    }
    pub async fn forget_cast_pairing(&self, receiver: Receiver) -> Result<(), Error> {
        let port = self.configured_cast_port()?;
        self.spawn_network(async move { port.forget(receiver).await })
            .await
            .map_err(|_| Error::Unavailable)?
    }
    pub async fn prepare_native_cast(
        &self,
        source: PlaySource,
    ) -> Result<Box<dyn Prepared>, Error> {
        let port = self
            .services()
            .ports()
            .native_cast
            .clone()
            .ok_or(Error::Unavailable)?;
        self.spawn_network(async move { port.prepare(source).await })
            .await
            .map_err(|_| Error::Unavailable)?
    }

    /// Use observations from the current local viewing lease for this same
    /// channel, provider account and resolved stream.
    pub fn viewing_cast_format(
        &self,
        source: &PlaySource,
        authority: &iptv_guide::playback::ResolutionAuthority,
    ) -> SourceFormat {
        #[cfg(feature = "native")]
        if self.viewing_observed_dash(source, authority) {
            return SourceFormat::Dash;
        }
        #[cfg(not(feature = "native"))]
        let _ = (source, authority);
        SourceFormat::Unknown
    }

    pub async fn prepare_cast(
        &self,
        ticket: u64,
        receiver: Receiver,
        source: Source,
        authority: &iptv_guide::playback::ResolutionAuthority,
        grant: ExternalPlaybackAuthorization,
        pairing: PairingPrompt,
    ) -> Result<Box<dyn Prepared>, Error> {
        let port = self.configured_cast_port()?;
        let generation = self.cast.generation.clone();
        let services = self.services();
        if !services.tasks_ready() {
            return Err(Error::Unavailable);
        }
        let configured_provider =
            grant.permits_receiver_fetch() && configured_provider_url(authority, &source.media);
        let cancel = CancelOnDrop(CancelToken::new());
        let signal = cancel.0.clone();
        self.spawn_cast_worker(signal.clone(), async move {
            let check = || {
                if signal.is_canceled()
                    || generation.load(std::sync::atomic::Ordering::Acquire) != ticket
                {
                    Err(Error::Cancelled)
                } else if !grant.is_current() {
                    Err(Error::Denied)
                } else {
                    Ok(())
                }
            };
            let mut prepare = port.prepare(receiver, source, configured_provider, pairing);
            loop {
                check()?;
                let deadline = crate::time::Instant::now() + std::time::Duration::from_millis(250);
                if let Ok(result) = services.timeout_at(deadline, prepare.as_mut()).await {
                    check()?;
                    return result;
                }
            }
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
    pub async fn load_cast(
        &self,
        ticket: u64,
        mut prepared: Box<dyn Prepared>,
        grant: ExternalPlaybackAuthorization,
    ) -> Result<Box<dyn Prepared>, Error> {
        let generation = self.cast.generation.clone();
        self.spawn_network(async move {
            if generation.load(std::sync::atomic::Ordering::Acquire) != ticket
                || !grant.is_current()
            {
                return Err(Error::Denied);
            }
            prepared.guard(Box::new(move || {
                generation.load(std::sync::atomic::Ordering::Acquire) == ticket
                    && grant.is_current()
            }));
            prepared.load().await?;
            Ok(prepared)
        })
        .await
        .map_err(|_| Error::Unknown)?
    }
    pub async fn admit_cast(
        &self,
        ticket: u64,
        mut prepared: Box<dyn Prepared>,
        destination: Destination,
        claim: Box<dyn Send>,
        grant: ExternalPlaybackAuthorization,
    ) -> Result<bool, Error> {
        if self.lifecycle.shutdown_requested().get()
            || self.cast.active.borrow().is_some()
            || !grant.is_current()
        {
            return Err(Error::Denied);
        }
        let generation = self.cast.generation.clone();
        let guarded_generation = generation.clone();
        let guarded_grant = grant.clone();
        prepared.guard(Box::new(move || {
            guarded_generation.load(std::sync::atomic::Ordering::Acquire) == ticket
                && guarded_grant.is_current()
        }));
        let cancel = CancelOnDrop(CancelToken::new());
        let signal = cancel.0.clone();
        let (offer, offered) = oneshot::channel();
        let services = self.services();
        let authorization = Arc::new(Authorization {
            grant,
            services: Box::new(services.clone()),
        });
        let worker_authorization = authorization.clone();
        let admission = async move {
            // Even if the UI drops its future, allow() must finish on this executor:
            // it may have opened the upstream already and must join its retirement.
            if signal.is_canceled()
                || generation.load(std::sync::atomic::Ordering::Acquire) != ticket
                || !worker_authorization.grant.is_current()
            {
                return Err(Error::Denied);
            }
            let admitted = prepared.allow(&worker_authorization).await?;
            let remote = admitted.remote.clone();
            let claim = Arc::new(Mutex::new(Some(claim)));
            if !signal.is_canceled()
                && generation.load(std::sync::atomic::Ordering::Acquire) == ticket
                && worker_authorization.grant.is_current()
                && offer.send((admitted, claim.clone())).is_ok()
            {
                // The owner may be suspended after the offer. Keep watching its grant
                // until the owner has taken the claim or the relay must be retired.
                let _ = worker_authorization
                    .while_current(async {
                        signal.canceled().await;
                        Ok(())
                    })
                    .await;
            }
            // Publication takes the claim without yielding. Every other path
            // leaves it here until the admitted relay has actually closed.
            let unclaimed = claim.lock().expect("cast claim poisoned").take();
            if let Some(claim) = unclaimed {
                retire_abandoned(&services, remote, claim).await?;
                return Err(Error::Denied);
            }
            Ok(())
        };
        let job = self.spawn_cast_worker(cancel.0.clone(), admission);
        if let Ok((admitted, claim)) = offered.await
            && self.cast_intent_current(ticket)
            && !self.lifecycle.shutdown_requested().get()
            && self.cast.active.borrow().is_none()
            && let Some(claim) = claim
                .lock()
                .expect("cast claim poisoned")
                .take_if(|_| authorization.grant.is_current())
        {
            *self.cast.active.borrow_mut() = Some(Active {
                receiver: destination.receiver,
                key: destination.key,
                authority: destination.authority,
                remote: admitted.remote,
                ticket,
                failed_polls: 0,
                claim,
            });
            return Ok(admitted.paused);
        }
        drop(cancel);
        job.await.map_err(|_| Error::Unknown)??;
        Err(Error::Denied)
    }

    fn spawn_cast_worker<T: crate::MaybeSend + 'static>(
        &self,
        cancel: CancelToken,
        work: impl Future<Output = Result<T, Error>> + crate::MaybeSend + 'static,
    ) -> crate::execution::Join<Result<T, Error>> {
        let (done, waiting) = mpsc::channel();
        let mut workers = self.cast.workers.borrow_mut();
        workers.retain(|worker| matches!(worker.done.try_recv(), Err(mpsc::TryRecvError::Empty)));
        workers.push(Worker {
            cancel,
            done: waiting,
        });
        let services = self.services();
        self.spawn_network(async move {
            // A bounded drain can time out. Keep its executor alive until this relay is closed.
            let result = work.await;
            let _ = done.send(());
            drop(services);
            result
        })
    }

    /// Stop admission and revoke open relays while the other services start draining.
    pub(crate) fn close_cast(&self) {
        self.next_cast_intent();
        if let Some(active) = self.cast.active.borrow_mut().take() {
            self.parental_end_transfer(&iptv_core::parental::Target::live(
                active.authority.source(),
                active.authority.channel().id.as_str(),
            ));
            let services = self.services();
            drop(self.spawn_cast_worker(CancelToken::new(), async move {
                let _ = retire_abandoned(&services, active.remote, active.claim).await;
                Ok(())
            }));
        }
    }

    pub(crate) fn drain_cast(&self, deadline: crate::time::Instant) -> bool {
        let mut complete = true;
        self.cast.workers.borrow_mut().retain(|worker| {
            let left = deadline.saturating_duration_since(crate::time::Instant::now());
            let result = if self.services().has_workers() {
                worker.done.recv_timeout(left)
            } else {
                worker.done.try_recv().map_err(|err| match err {
                    mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                    mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
                })
            };
            complete &= result.is_ok();
            result == Err(mpsc::RecvTimeoutError::Timeout)
        });
        complete
    }
    pub async fn cast_command(&self, command: Command) -> CastObservation<()> {
        let remote = self
            .cast
            .active
            .borrow()
            .as_ref()
            .map(|active| active.remote.clone());
        let Some(remote) = remote else {
            return CastObservation {
                result: Err(Error::Unavailable),
                viewer_stopped: false,
            };
        };
        let worker = remote.clone();
        let result = self
            .spawn_network(async move {
                if command == Command::Stop {
                    worker.stop_checked().await
                } else {
                    worker.command(command).await
                }
            })
            .await;
        let result = match result {
            Ok(result) => {
                if command == Command::Stop {
                    self.clear_cast(&remote);
                }
                result
            }
            Err(_) => Err(Error::Unknown),
        };
        CastObservation {
            result,
            viewer_stopped: remote.viewer_stopped(),
        }
    }
    /// Stop the current network media before a new load on the same receiver.
    /// The receiver application stays open for the replacement.
    pub async fn replace_network_cast(&self) -> CastObservation<()> {
        let remote = self
            .cast
            .active
            .borrow()
            .as_ref()
            .filter(|active| matches!(active.receiver, Target::Network(_)))
            .map(|active| active.remote.clone());
        let Some(remote) = remote else {
            return CastObservation {
                result: Err(Error::Unavailable),
                viewer_stopped: false,
            };
        };
        let worker = remote.clone();
        let result = self
            .spawn_network(async move { worker.stop_for_replacement().await })
            .await;
        let result = result.map_err(|_| Error::Unknown).and_then(|result| {
            self.clear_cast(&remote);
            result
        });
        CastObservation {
            result,
            viewer_stopped: remote.viewer_stopped(),
        }
    }
    /// Retire the old media before a channel replacement while keeping the
    /// native player's selected route. Explicit Stop always disconnects it.
    pub async fn replace_native_cast(&self) -> Result<(), Error> {
        let remote = self
            .cast
            .active
            .borrow()
            .as_ref()
            .filter(|active| active.receiver == Target::AirPlay)
            .map(|active| active.remote.clone())
            .ok_or(Error::Unavailable)?;
        let worker = remote.clone();
        self.spawn_network(async move { worker.retire_for_replacement().await })
            .await
            .map_err(|_| Error::Unknown)?;
        self.clear_cast(&remote);
        Ok(())
    }
    fn clear_cast(&self, remote: &Arc<dyn Remote>) {
        let mut slot = self.cast.active.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.remote, remote))
            && let Some(active) = slot.take()
        {
            self.parental_end_transfer(&iptv_core::parental::Target::live(
                active.authority.source(),
                active.authority.channel().id.as_str(),
            ));
        }
    }
    pub fn cast_parental_target(&self) -> Option<iptv_core::parental::Target> {
        self.cast.active.borrow().as_ref().map(|a| {
            iptv_core::parental::Target::live(
                a.authority.source(),
                a.authority.channel().id.as_str(),
            )
        })
    }
    pub fn active_cast_ticket(&self) -> Option<u64> {
        self.cast
            .active
            .borrow()
            .as_ref()
            .map(|active| active.ticket)
    }

    pub async fn poll_cast(&self, ticket: u64) -> CastObservation {
        let active = self
            .cast
            .active
            .borrow()
            .as_ref()
            .filter(|active| active.ticket == ticket)
            .map(|active| (active.authority.clone(), active.remote.clone()));
        let Some((authority, remote)) = active else {
            return CastObservation {
                result: Err(Error::Unavailable),
                viewer_stopped: false,
            };
        };
        let result = self.poll_cast_state(ticket, authority, &remote).await;
        CastObservation {
            result,
            viewer_stopped: remote.viewer_stopped(),
        }
    }

    async fn poll_cast_state(
        &self,
        ticket: u64,
        authority: iptv_guide::playback::ResolutionAuthority,
        remote: &Arc<dyn Remote>,
    ) -> Result<RemoteState, Error> {
        let allowed = self
            .authorize_cast_playback(authority)
            .await
            .ok()
            .flatten()
            .is_some_and(|grant| {
                grant.is_current()
                    && (!remote.fetches_from_provider() || grant.permits_receiver_fetch())
            });
        if self.active_cast_ticket() != Some(ticket) {
            return Err(Error::Unavailable);
        }
        let outcome = if allowed {
            let worker = remote.clone();
            let observed = self
                .spawn_network(async move { worker.state().await })
                .await
                .map_err(|_| Error::Unknown)?;
            let mut slot = self.cast.active.borrow_mut();
            let active = slot
                .as_mut()
                .filter(|active| active.ticket == ticket)
                .ok_or(Error::Unavailable)?;
            match observed {
                Ok(observed) => {
                    active.failed_polls = 0;
                    Ok(observed)
                }
                // An OS-initiated stop has already joined local retirement.
                // End the transfer and keep the confirmed receiver result.
                Err(error @ (Error::StopUnconfirmed | Error::ProviderStopUnconfirmed)) => {
                    Err(error)
                }
                Err(_) => {
                    // Keep serving briefly while the last observation grows stale.
                    // A disconnected network route requires a fresh selection.
                    active.failed_polls = active.failed_polls.saturating_add(1);
                    if active.failed_polls < 3 {
                        return Ok(RemoteState::Loading);
                    }
                    Ok(RemoteState::Ended)
                }
            }
        } else {
            Ok(RemoteState::Ended)
        };
        if matches!(
            outcome,
            Ok(RemoteState::Ended) | Err(Error::StopUnconfirmed | Error::ProviderStopUnconfirmed)
        ) {
            let worker = remote.clone();
            let retired = self
                .spawn_network(async move {
                    if allowed {
                        worker.retire_checked().await
                    } else {
                        worker.stop_checked().await
                    }
                })
                .await
                .map_err(|_| Error::Unknown)?;
            self.clear_cast(remote);
            retired?;
        }
        outcome
    }
}

#[cfg(all(test, feature = "native"))]
mod tests;
