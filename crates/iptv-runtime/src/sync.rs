//! Sharing this device's library with another one, and importing another's.
//!
//! Nothing runs until the user opens Share or Import. One session runs at a
//! time; starting another, changing what to include or leaving ends it. The
//! transport and its one-time keys are `iptv-sync`'s.

use std::cell::RefCell;
use std::rc::Rc;
#[cfg(feature = "native")]
use std::time::Duration;

#[cfg(feature = "native")]
use iptv_sync::{
    Refusal, SyncError, SyncState, SyncedParental,
    nearby::{self, NearbyDevice, NearbyNetwork},
    transport::{
        self, ImportSource, ReceiveSession, SendTarget, ShareEvent, ShareSession, SyncCancel,
        TransportMode,
    },
};

pub use crate::model::{
    SyncCounts, SyncDevice, SyncFailure, SyncPhase, SyncRequest, SyncScope, SyncStatus, SyncTicket,
    TicketPurpose,
};
use crate::{Runtime, RuntimeEvent};

/// The host saves the approved setup only after any library merge succeeds.
pub type ApplySetup = std::pin::Pin<Box<dyn Future<Output = Result<(), SyncFailure>>>>;

/// The host reviews an incoming setup before any library changes.
pub type ReviewSetup = Box<
    dyn FnOnce(
        iptv_sync::DeviceSetup,
        SyncCounts,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<ApplySetup, SyncFailure>>>>,
>;

/// How long a code stays valid.
#[cfg(feature = "native")]
const SHARE_LIFETIME: Duration = Duration::from_secs(300);

/// How many numbers may be used up by wrong tries before this device shows only
/// its code: somebody is guessing.
#[cfg(feature = "native")]
const MAX_NUMBERS_SPENT: usize = 3;

/// How long reaching the other device may take.
#[cfg(feature = "native")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct State {
    inner: RefCell<Inner>,
}

#[derive(Default)]
struct Inner {
    status: SyncStatus,
    /// Counts sessions: a finished one must not touch its successor's status.
    generation: u64,
    listener: Option<Rc<dyn Fn(SyncStatus)>>,
    #[cfg(feature = "native")]
    cancel: Option<SyncCancel>,
    /// Counts requests across sessions, independently of the pairing code.
    #[cfg(feature = "native")]
    request_id: u64,
    /// The answer a nearby device waits for.
    #[cfg(feature = "native")]
    answer: Option<tokio::sync::oneshot::Sender<bool>>,
    /// Ends the search for nearby devices.
    #[cfg(feature = "native")]
    browsing: Option<SyncCancel>,
    /// The devices behind [`SyncStatus::nearby`].
    #[cfg(feature = "native")]
    devices: Vec<NearbyDevice>,
    #[cfg(all(feature = "native", feature = "test-support"))]
    test_network: Option<Option<NearbyNetwork>>,
}

impl State {
    /// Ends everything on the network; nobody is told any more.
    pub(crate) fn shut_down(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.listener = None;
        inner.end_session();
        #[cfg(feature = "native")]
        inner.end_search();
    }
}

impl Inner {
    /// Ends the running session, if any. Its work ends in the background.
    fn end_session(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        #[cfg(feature = "native")]
        {
            self.answer = None;
            if let Some(cancel) = self.cancel.take() {
                cancel.cancel();
            }
        }
        self.status.phase = SyncPhase::Idle;
    }

    /// Ends the search for nearby devices, if any.
    #[cfg(feature = "native")]
    fn end_search(&mut self) {
        if let Some(search) = self.browsing.take() {
            search.cancel();
        }
        self.devices.clear();
    }
}

impl Runtime {
    /// Registers a UI listener invoked whenever the sync status changes.
    pub fn on_sync_status(&self, listener: Rc<dyn Fn(SyncStatus)>) {
        self.backup.sync.inner.borrow_mut().listener = Some(listener);
    }

    /// Changes the sync state, then tells the UI.
    fn update_sync(&self, change: impl FnOnce(&mut Inner)) {
        let (status, listener) = {
            let mut inner = self.backup.sync.inner.borrow_mut();
            change(&mut inner);
            (inner.status.clone(), inner.listener.clone())
        };
        if let Some(listener) = listener {
            listener(status.clone());
        }
        self.emit(RuntimeEvent::SyncUpdated(status));
    }

    /// Ends a running share or import once the PIN locks the settings again.
    pub(crate) fn end_locked_sync(&self) {
        #[cfg(feature = "native")]
        if self.parental_has_pin()
            && !self.parental_settings_allowed()
            && self.backup.sync.inner.borrow().cancel.is_some()
        {
            self.update_sync(|inner| {
                inner.end_session();
                inner.status.phase = SyncPhase::Failed(SyncFailure::Locked);
            });
        }
    }

    /// Guards a pending setup dialog against leaving the screen or changing scope.
    pub fn sync_generation(&self) -> u64 {
        self.backup.sync.inner.borrow().generation
    }

    /// Returns the current sync status snapshot.
    #[must_use]
    pub fn sync_status(&self) -> SyncStatus {
        self.backup.sync.inner.borrow().status.clone()
    }

    /// Chooses what to include when sharing. Ends a running session, so nothing
    /// the user just turned off is ever sent.
    pub fn set_sync_scope(&self, scope: SyncScope) {
        self.update_sync(|inner| {
            inner.end_session();
            inner.status.scope = scope;
        });
    }

    /// Ends the running share or import.
    pub fn cancel_sync(&self) {
        self.update_sync(Inner::end_session);
    }

    /// Ends the running share or import and the search for nearby devices.
    pub fn leave_sync(&self) {
        self.update_sync(|inner| {
            inner.end_session();
            #[cfg(feature = "native")]
            inner.end_search();
            inner.status.nearby.clear();
            inner.status.searching = false;
        });
    }
}

/// Builds without the native transport: the UI does not offer sync.
#[cfg(not(feature = "native"))]
impl Runtime {
    pub fn share_library(self: &Rc<Self>, _device_name: String) {}
    pub fn answer_sync_request(&self, _id: u64, _approve: bool) {}
    pub fn find_sync_devices(self: &Rc<Self>, _purpose: TicketPurpose) {}
    pub fn import_with_code(self: &Rc<Self>, _code: &str, _device_name: String) {}
    pub fn receive_library(self: &Rc<Self>, _device_name: String) {}
    pub fn receive_setup(self: &Rc<Self>, _device_name: String, _review: Option<ReviewSetup>) {}
    pub fn send_setup(
        self: &Rc<Self>,
        _code: &str,
        _device_name: String,
        _setup: Option<iptv_sync::DeviceSetup>,
    ) {
    }
    pub fn send_with_code(self: &Rc<Self>, _code: &str, _device_name: String) {}
    pub fn send_setup_to_device(
        self: &Rc<Self>,
        _id: &str,
        _number: String,
        _device_name: String,
        _setup: Option<iptv_sync::DeviceSetup>,
    ) {
    }
    pub fn send_to_device(self: &Rc<Self>, _id: &str, _number: String, _device_name: String) {}
    pub fn import_from_device(self: &Rc<Self>, _id: &str, _device_name: String) {}
}

#[cfg(feature = "native")]
impl Runtime {
    /// Keeps tests off the real network: sessions stay on this machine, and
    /// devices only find each other on `nearby`, if given.
    #[cfg(feature = "test-support")]
    pub fn set_sync_network_for_test(&self, nearby: Option<NearbyNetwork>) {
        self.backup.sync.inner.borrow_mut().test_network = Some(nearby);
    }

    fn sync_network(&self) -> (TransportMode, Option<NearbyNetwork>) {
        if self
            .network()
            .vpn()
            .is_some_and(|vpn| vpn.state().enabled())
        {
            return (TransportMode::Network, None);
        }
        #[cfg(feature = "test-support")]
        if let Some(nearby) = &self.backup.sync.inner.borrow().test_network {
            return (TransportMode::LoopbackOnly, nearby.clone());
        }
        // iOS gives multicast only to apps with a special entitlement.
        let nearby = (!cfg!(target_os = "ios")).then(NearbyNetwork::lan);
        (TransportMode::Network, nearby)
    }

    /// Starts a session in `phase`, ending the one before: its generation and
    /// cancellation. `None` while parental controls keep the library closed.
    fn begin_sync(&self, phase: SyncPhase) -> Option<(u64, SyncCancel)> {
        if self
            .network()
            .vpn()
            .is_some_and(|vpn| vpn.state().enabled())
        {
            self.update_sync(|inner| {
                inner.end_session();
                inner.status.phase = SyncPhase::Failed(SyncFailure::Unreachable);
            });
            return None;
        }
        let locked = self.parental_has_pin() && !self.parental_settings_allowed();
        let cancel = SyncCancel::new();
        self.update_sync(|inner| {
            inner.end_session();
            if locked {
                inner.status.phase = SyncPhase::Failed(SyncFailure::Locked);
            } else {
                inner.cancel = Some(cancel.clone());
                inner.status.phase = phase;
            }
        });
        let generation = self.backup.sync.inner.borrow().generation;
        (!locked).then_some((generation, cancel))
    }

    /// Changes the state of session `generation`; false when it has ended.
    fn update_sync_session(&self, generation: u64, change: impl FnOnce(&mut Inner)) -> bool {
        let current = self.backup.sync.inner.borrow().generation == generation;
        if current {
            self.update_sync(change);
        }
        current
    }

    fn finish_sync(&self, generation: u64, phase: SyncPhase) {
        self.update_sync_session(generation, |inner| {
            inner.cancel = None;
            inner.answer = None;
            inner.status.phase = phase;
        });
    }

    fn fail_sync(&self, generation: u64, reason: SyncFailure) {
        self.finish_sync(generation, SyncPhase::Failed(reason));
    }

    /// Whether parental controls leave the library open, as stored: the PIN may
    /// have locked it since the screen was opened.
    async fn library_open(&self) -> bool {
        self.parental_refresh_targets(Vec::new()).await.is_ok() && self.parental_settings_allowed()
    }

    async fn library_to_share(
        &self,
        scope: SyncScope,
        allow_empty: bool,
    ) -> Result<SyncState, SyncFailure> {
        if !self.library_open().await {
            return Err(SyncFailure::Locked);
        }
        if !scope.any() && allow_empty {
            return Ok(SyncState::empty());
        }
        let mut state = self
            .services()
            .call(move |store| store.export_sync_state(scope))
            .await
            .map_err(|err| {
                log::warn!("iptv sync: could not read the library: {err}");
                SyncFailure::LibraryReadFailed
            })?;
        if !allow_empty && SyncCounts::from(&state).is_empty() {
            return Err(SyncFailure::NothingToShare);
        }
        let policy = crate::parental::policy_settings(&self.settings());
        state.parental.live = policy.live;
        state.parental.vod = policy.vod;
        state.parental.settings = policy.settings;
        Ok(state)
    }

    /// Protects here what the other device protects. The PIN stays there: this
    /// device asks for one of its own at the first lock.
    async fn adopt_protection(
        self: &Rc<Self>,
        from: &SyncedParental,
    ) -> Result<(), crate::settings::SaveError> {
        use iptv_settings::{Value, keys};
        let mut switches = Vec::new();
        if from.live {
            switches.push((keys::PARENTAL_LIVE_ENABLED.as_str(), Value::Bool(true)));
        }
        if from.vod {
            switches.push((keys::PARENTAL_VOD_ENABLED.as_str(), Value::Bool(true)));
        }
        if from.settings {
            let all = Value::Enum("blocked_content_and_settings".into());
            switches.push((keys::PARENTAL_REQUIRE_PIN_FOR.as_str(), all));
        }
        crate::settings::save_switches(self, switches).await
    }

    /// Shares this device's library: shows a one-time code and announces the
    /// device nearby until one device imported it or the code ran out.
    pub fn share_library(self: &Rc<Self>, device_name: String) {
        let Some((generation, cancel)) = self.begin_sync(SyncPhase::StartingShare) else {
            return;
        };
        let scope = self.sync_status().scope;
        if !scope.any() {
            return self.fail_sync(generation, SyncFailure::EmptyScope);
        }
        let (mode, network) = self.sync_network();
        let services = self.services();
        let owner = Rc::clone(self);
        self.spawn(async move {
            let state = match owner.library_to_share(scope, false).await {
                Ok(state) => state,
                Err(reason) => return owner.fail_sync(generation, reason),
            };

            if cancel.is_canceled() {
                return;
            }
            let device_name = iptv_sync::sanitize_device_name(&device_name);
            let (events, mut happened) = tokio::sync::mpsc::unbounded_channel();
            let name = device_name.clone();
            let started = services
                .spawn(async move { ShareSession::start(mode, state, scope, &name, events).await })
                .await;
            let session = match started {
                Ok(Ok(session)) => session,
                failed => {
                    if let Ok(Err(err)) = failed {
                        log::warn!("iptv sync: could not start sharing: {err}");
                    }
                    return owner.fail_sync(generation, SyncFailure::Unreachable);
                }
            };
            // Announced for exactly as long as the session is served.
            let network = network.as_ref().filter(|_| !cancel.is_canceled());
            let announced = announce(network, session.announcement());
            let sharing = SyncPhase::Sharing {
                ticket: session.ticket().encode(),
                device_name: announced.is_some().then_some(device_name),
                request: None,
            };
            if !owner.update_sync_session(generation, |inner| {
                inner.status.phase = sharing.clone();
            }) {
                drop(services.spawn(session.close()));
                return;
            }

            // A share session is up until it ends or is cancelled: long-lived.
            let served = iptv_import::work_ledger::long_lived("sync.share_session", || {
                services.spawn(async move {
                    let _announced = announced;
                    session.serve(SHARE_LIFETIME, cancel).await
                })
            });
            // Ends with the session, which holds the sender.
            while let Some(event) = happened.recv().await {
                owner.update_sync_session(generation, |inner| {
                    inner.answer = None;
                    inner.status.phase = match event {
                        ShareEvent::Request(asked) => {
                            inner.request_id = inner.request_id.wrapping_add(1);
                            inner.answer = Some(asked.answer);
                            with_request(
                                &sharing,
                                SyncRequest {
                                    id: inner.request_id,
                                    device_name: asked.device_name,
                                    code: asked.code,
                                },
                            )
                        }
                        ShareEvent::Sending { device_name } => SyncPhase::Sending { device_name },
                        ShareEvent::Waiting => sharing.clone(),
                    };
                });
            }
            match served.await {
                Ok(Ok(shared)) => owner.finish_sync(
                    generation,
                    SyncPhase::Shared {
                        device_name: shared.device_name,
                        counts: shared.counts,
                    },
                ),
                Ok(Err(SyncError::Timeout)) => owner.fail_sync(generation, SyncFailure::Expired),
                _ => owner.fail_sync(generation, SyncFailure::Unreachable),
            }
        });
    }

    /// Answers the nearby device in [`SyncPhase::Sharing`]'s request.
    pub fn answer_sync_request(&self, id: u64, approve: bool) {
        let approve = approve && (!self.parental_has_pin() || self.parental_settings_allowed());
        self.update_sync(|inner| {
            let SyncPhase::Sharing { request, .. } = &mut inner.status.phase else {
                return;
            };
            if request.as_ref().map(|asked| asked.id) != Some(id) {
                return;
            }
            *request = None;
            if let Some(answer) = inner.answer.take() {
                let _ = answer.send(approve);
            }
        });
    }

    /// Looks for devices with `purpose` on this network, into
    /// [`SyncStatus::nearby`], until [`leave_sync`](Self::leave_sync).
    pub fn find_sync_devices(self: &Rc<Self>, purpose: TicketPurpose) {
        let (_, Some(network)) = self.sync_network() else {
            return;
        };
        let cancel = SyncCancel::new();
        self.update_sync(|inner| {
            inner.end_search();
            inner.status.nearby.clear();
            inner.status.searching = true;
            inner.browsing = Some(cancel.clone());
        });
        let services = self.services();
        let owner = Rc::clone(self);
        self.spawn(async move {
            let search = cancel.clone();
            let mut found = match services
                .spawn(async move { nearby::browse(&network, search) })
                .await
            {
                Ok(Ok(found)) => found,
                Ok(Err(err)) => return log::warn!("iptv sync: {err}"),
                Err(_) => return,
            };
            while found.changed().await.is_ok() && !cancel.is_canceled() {
                let mut devices = found.borrow_and_update().clone();
                devices.retain(|device| device.purpose == purpose);
                owner.update_sync(|inner| {
                    inner.status.nearby = devices
                        .iter()
                        .map(|device| SyncDevice {
                            id: device.endpoint_id.clone(),
                            device_name: device.device_name.clone(),
                        })
                        .collect();
                    inner.devices = devices;
                });
            }
        });
    }

    /// Imports the library behind a scanned or pasted code.
    pub fn import_with_code(self: &Rc<Self>, code: &str, device_name: String) {
        match SyncTicket::decode(code) {
            Ok(ticket) if ticket.purpose == TicketPurpose::Share => {
                self.import_library(ImportSource::Ticket(ticket), device_name);
            }
            Ok(_) => self.reject_code(&SyncError::WrongDirection),
            Err(err) => self.reject_code(&err),
        }
    }

    fn reject_code(&self, err: &SyncError) {
        let reason = failure(err);
        self.update_sync(|inner| {
            inner.end_session();
            inner.status.phase = SyncPhase::Failed(reason);
        });
    }

    /// Sends this library to the device whose code was scanned.
    pub fn send_with_code(self: &Rc<Self>, code: &str, device_name: String) {
        self.send_setup(code, device_name, None);
    }

    pub fn send_setup(
        self: &Rc<Self>,
        code: &str,
        device_name: String,
        setup: Option<iptv_sync::DeviceSetup>,
    ) {
        let ticket = match SyncTicket::decode(code) {
            Ok(ticket) if ticket.purpose == TicketPurpose::Receive => ticket,
            Ok(_) => return self.reject_code(&SyncError::WrongDirection),
            Err(err) => return self.reject_code(&err),
        };
        let device = ticket.device_name.clone();
        self.send_library(SendTarget::Ticket(ticket), device, device_name, setup);
    }

    /// Sends this library to the nearby device `id`, which shows `number`.
    pub fn send_to_device(self: &Rc<Self>, id: &str, number: String, device_name: String) {
        self.send_setup_to_device(id, number, device_name, None);
    }

    pub fn send_setup_to_device(
        self: &Rc<Self>,
        id: &str,
        number: String,
        device_name: String,
        setup: Option<iptv_sync::DeviceSetup>,
    ) {
        let device = {
            let inner = self.backup.sync.inner.borrow();
            inner.devices.iter().find(|d| d.endpoint_id == id).cloned()
        };
        let Some(device) = device else {
            return self.reject_code(&SyncError::Timeout);
        };
        let name = device.device_name.clone();
        self.send_library(
            SendTarget::Nearby { device, number },
            name,
            device_name,
            setup,
        );
    }

    fn send_library(
        self: &Rc<Self>,
        target: SendTarget,
        device: String,
        device_name: String,
        setup: Option<iptv_sync::DeviceSetup>,
    ) {
        let Some((generation, cancel)) = self.begin_sync(SyncPhase::Sending {
            device_name: device,
        }) else {
            return;
        };
        let scope = self.sync_status().scope;
        if !scope.any() && setup.is_none() {
            return self.fail_sync(generation, SyncFailure::EmptyScope);
        }
        let (mode, _) = self.sync_network();
        let services = self.services();
        let owner = Rc::clone(self);
        self.spawn(async move {
            let state = match owner.library_to_share(scope, setup.is_some()).await {
                Ok(state) => state,
                Err(reason) => return owner.fail_sync(generation, reason),
            };
            if cancel.is_canceled() {
                return;
            }
            let sent = services.spawn(async move {
                transport::send(
                    mode,
                    &target,
                    transport::Transfer { state, setup },
                    scope,
                    &device_name,
                    CONNECT_TIMEOUT,
                    cancel,
                )
                .await
            });
            match sent.await {
                Ok(Ok(shared)) => owner.finish_sync(
                    generation,
                    SyncPhase::Shared {
                        device_name: shared.device_name,
                        counts: shared.counts,
                    },
                ),
                Ok(Err(err)) => {
                    log::warn!("iptv sync: could not send: {err}");
                    owner.fail_sync(generation, failure(&err));
                }
                Err(_) => owner.fail_sync(generation, SyncFailure::Unreachable),
            }
        });
    }

    /// Shows a code for the device that has the library to scan and a number for
    /// it to type, and new ones whenever they run out, until a library arrived
    /// or the session ends.
    pub fn receive_library(self: &Rc<Self>, device_name: String) {
        self.receive_setup(device_name, None);
    }

    pub fn receive_setup(self: &Rc<Self>, device_name: String, review: Option<ReviewSetup>) {
        let Some((generation, cancel)) = self.begin_sync(SyncPhase::StartingReceive) else {
            return;
        };
        let (mode, network) = self.sync_network();
        let services = self.services();
        let owner = Rc::clone(self);
        let device_name = iptv_sync::sanitize_device_name(&device_name);
        self.spawn(async move {
            let mut spent = 0;
            let import = loop {
                let (events, mut happened) = tokio::sync::mpsc::unbounded_channel();
                let name = device_name.clone();
                let started = services
                    .spawn(async move { ReceiveSession::start(mode, &name, events).await })
                    .await;
                let session = match started {
                    Ok(Ok(session)) => session,
                    failed => {
                        if let Ok(Err(err)) = failed {
                            log::warn!("iptv sync: could not show a code: {err}");
                        }
                        // The nearby list may still work: no reason to fail.
                        return owner.finish_sync(generation, SyncPhase::Idle);
                    }
                };
                // Announced for exactly as long as the session is served.
                let network = network
                    .as_ref()
                    .filter(|_| spent < MAX_NUMBERS_SPENT && !cancel.is_canceled());
                let announced = announce(network, session.announcement());
                let receiving = SyncPhase::Receiving {
                    ticket: session.ticket().encode(),
                    device_name: device_name.clone(),
                    number: announced.is_some().then(|| session.number().to_owned()),
                };
                if !owner.update_sync_session(generation, |inner| {
                    inner.status.phase = receiving.clone();
                }) {
                    drop(services.spawn(session.close()));
                    return;
                }
                let canceled = cancel.clone();
                let served = services.spawn(async move {
                    let _announced = announced;
                    session.serve(SHARE_LIFETIME, canceled).await
                });
                // Ends with the session, which holds the sender.
                while let Some(sender) = happened.recv().await {
                    owner.update_sync_session(generation, |inner| {
                        inner.status.phase = match sender {
                            Some(device_name) => SyncPhase::Importing {
                                device_name,
                                code: None,
                            },
                            None => receiving.clone(),
                        };
                    });
                }
                match served.await {
                    Ok(Ok(import)) => break import,
                    Ok(Err(SyncError::Timeout)) => {}
                    Ok(Err(SyncError::NumberSpent)) => spent += 1,
                    _ => return owner.finish_sync(generation, SyncPhase::Idle),
                }
            };
            let mut import = import;
            let mut commit = None;
            if let Some(setup) = import.setup.take() {
                if !import.scope.any() {
                    import.state = SyncState::empty();
                }
                let accepted = match review {
                    Some(review) if owner.library_open().await && !cancel.is_canceled() => {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => Err(SyncFailure::Declined),
                            () = import.sender_gone() => Err(SyncFailure::Unreachable),
                            accepted = review(setup, SyncCounts::from(&import.state)) => accepted,
                        }
                    }
                    _ => Err(SyncFailure::Locked),
                };
                let apply = match accepted {
                    Ok(apply) => apply,
                    Err(reason) => {
                        if reason == SyncFailure::Declined {
                            drop(services.spawn(import.decline()));
                        } else {
                            drop(services.spawn(import.finish(false)));
                        }
                        return owner.fail_sync(generation, reason);
                    }
                };
                if cancel.is_canceled() {
                    drop(services.spawn(import.finish(false)));
                    return;
                }
                if !import.scope.any() {
                    let device_name = import.device_name.clone();
                    let counts = SyncCounts::from(&import.state);
                    if let Err(reason) = apply.await {
                        drop(services.spawn(import.finish(false)));
                        return owner.fail_sync(generation, reason);
                    }
                    drop(services.spawn(import.finish(true)));
                    return owner.finish_sync(
                        generation,
                        SyncPhase::Imported {
                            device_name,
                            counts,
                        },
                    );
                }
                commit = Some(apply);
            }
            owner.store_import(generation, cancel, import, commit).await;
        });
    }

    /// Asks the nearby device `id` for its library.
    pub fn import_from_device(self: &Rc<Self>, id: &str, device_name: String) {
        let device = {
            let inner = self.backup.sync.inner.borrow();
            inner.devices.iter().find(|d| d.endpoint_id == id).cloned()
        };
        // A device that just left is gone from the list, too.
        if let Some(device) = device {
            self.import_library(ImportSource::Nearby(device), device_name);
        }
    }

    fn import_library(self: &Rc<Self>, source: ImportSource, device_name: String) {
        let Some((generation, cancel)) = self.begin_sync(SyncPhase::Importing {
            device_name: source.device_name().to_owned(),
            code: None,
        }) else {
            return;
        };
        let (mode, _) = self.sync_network();
        let services = self.services();
        let owner = Rc::clone(self);
        self.spawn(async move {
            let (code, compared) = tokio::sync::oneshot::channel();
            let canceled = cancel.clone();
            let fetched = services.spawn(async move {
                transport::import(
                    mode,
                    &source,
                    &device_name,
                    CONNECT_TIMEOUT,
                    canceled,
                    |shown| drop(code.send(shown)),
                )
                .await
            });
            // Answers at once when no comparison is needed: the import drops it.
            if let Ok(shown) = compared.await {
                owner.update_sync_session(generation, |inner| {
                    if let SyncPhase::Importing { code, .. } = &mut inner.status.phase {
                        *code = Some(shown);
                    }
                });
            }
            let import = match fetched.await {
                Ok(Ok(import)) => import,
                Ok(Err(err)) => {
                    log::warn!("iptv sync: could not import: {err}");
                    return owner.fail_sync(generation, failure(&err));
                }
                Err(_) => return owner.fail_sync(generation, SyncFailure::Unreachable),
            };
            owner.store_import(generation, cancel, import, None).await;
        });
    }

    async fn store_import(
        self: &Rc<Self>,
        generation: u64,
        cancel: SyncCancel,
        mut import: transport::Import,
        commit: Option<ApplySetup>,
    ) {
        let services = self.services();
        let state = std::mem::take(&mut import.state);
        if self.restore_is_pending() {
            drop(services.spawn(import.finish(false)));
            return self.fail_sync(generation, SyncFailure::LibrarySaveFailed);
        }
        if !self.library_open().await {
            drop(services.spawn(import.finish(false)));
            return self.fail_sync(generation, SyncFailure::Locked);
        }
        if self.restore_is_pending() {
            drop(services.spawn(import.finish(false)));
            return self.fail_sync(generation, SyncFailure::LibrarySaveFailed);
        }
        // First, so that nothing is stored that its locks do not protect.
        if !cancel.is_canceled()
            && let Err(err) = self.adopt_protection(&state.parental).await
        {
            log::warn!("iptv sync: could not turn on parental controls: {err}");
            drop(services.spawn(import.finish(false)));
            return self.fail_sync(generation, SyncFailure::LibrarySaveFailed);
        }
        enum MergeOutcome<T> {
            Canceled,
            RestorePending,
            Applied(T),
        }
        let scope = import.scope;
        let device_name = import.device_name.clone();
        let data_dir = services.directory().to_owned();
        let applied = services
            .call(move |store| {
                if cancel.is_canceled() {
                    return Ok(MergeOutcome::Canceled);
                }
                if crate::backup::is_pending(&data_dir) {
                    return Ok(MergeOutcome::RestorePending);
                }
                store
                    .merge_and_apply_sync_state(&state, scope)
                    .map(MergeOutcome::Applied)
            })
            .await;
        let setup = match (&applied, commit) {
            (Ok(MergeOutcome::Applied(_)), Some(apply)) if self.sync_generation() == generation => {
                tokio::select! {
                    biased;
                    () = import.sender_gone() => Err(SyncFailure::Unreachable),
                    result = apply => result,
                }
            }
            (_, Some(_)) => Err(SyncFailure::LibrarySaveFailed),
            (_, None) => Ok(()),
        };
        drop(services.spawn(
            import.finish(matches!(applied, Ok(MergeOutcome::Applied(_))) && setup.is_ok()),
        ));
        let (applied, summary) = match applied {
            Ok(MergeOutcome::Applied(applied)) => applied,
            Ok(MergeOutcome::Canceled) => return,
            Ok(MergeOutcome::RestorePending) => {
                return self.fail_sync(generation, SyncFailure::LibrarySaveFailed);
            }
            Err(err) => {
                log::warn!("iptv sync: could not store the library: {err}");
                return self.fail_sync(generation, SyncFailure::LibrarySaveFailed);
            }
        };

        // It is stored: show it even if the screen was left meanwhile,
        // unless this owner epoch was retired.
        if !services.is_current() {
            return;
        }
        if self.parental_refresh().await.is_err() {
            log::warn!("iptv sync: could not refresh the parental locks");
        }
        if !services.is_current() {
            return;
        }
        let sources_changed =
            !applied.added_source_ids.is_empty() || !applied.updated_source_ids.is_empty();
        if sources_changed {
            let snapshot = crate::library::snapshot(self).await;
            if !services.is_current() {
                return;
            }
            if let Ok(snapshot) = snapshot {
                crate::library::install(self, snapshot);
            }
        }
        let imported = match setup {
            Ok(()) => SyncPhase::Imported {
                device_name,
                counts: summary.into(),
            },
            Err(reason) => SyncPhase::Failed(reason),
        };
        self.update_sync(|inner| {
            // Giving up came too late for it, unless something else runs now.
            let waits = matches!(
                inner.status.phase,
                SyncPhase::Idle
                    | SyncPhase::StartingReceive
                    | SyncPhase::Receiving { .. }
                    | SyncPhase::Failed(SyncFailure::Locked)
            );
            if inner.generation == generation || waits {
                inner.end_session();
                inner.status.phase = imported;
            }
        });
        if sources_changed || applied.user_data_changed {
            self.emit(RuntimeEvent::LibraryChanged);
        }
        if applied.user_data_changed {
            crate::favorites::resync(self);
            if let Some(shown) = self.catalog.shown_source() {
                crate::data::organization_changed(self, shown);
            }
        }
        if sources_changed {
            crate::data::activate_after_sync(
                self,
                &applied.added_source_ids,
                &applied.updated_source_ids,
            );
        }
    }
}

#[cfg(feature = "native")]
fn announce(
    network: Option<&NearbyNetwork>,
    announcement: Option<(NearbyDevice, u16)>,
) -> Option<nearby::Announcement> {
    let (device, port) = announcement?;
    nearby::Announcement::start(network?, &device, port)
        .inspect_err(|err| log::warn!("iptv sync: {err}"))
        .ok()
}

#[cfg(feature = "native")]
fn with_request(sharing: &SyncPhase, asked: SyncRequest) -> SyncPhase {
    let mut phase = sharing.clone();
    if let SyncPhase::Sharing { request, .. } = &mut phase {
        *request = Some(asked);
    }
    phase
}

#[cfg(feature = "native")]
fn failure(err: &SyncError) -> SyncFailure {
    match err {
        SyncError::InvalidTicket(_) => SyncFailure::InvalidCode,
        SyncError::WrongDirection => SyncFailure::WrongDirection,
        SyncError::WrongNumber => SyncFailure::WrongNumber,
        // Ends a session that then starts anew.
        SyncError::NumberSpent => SyncFailure::Expired,
        SyncError::Incompatible | SyncError::Refused(Refusal::Incompatible) => {
            SyncFailure::Incompatible
        }
        SyncError::Refused(Refusal::Unauthorized) => SyncFailure::CodeRefused,
        SyncError::Refused(Refusal::Declined) => SyncFailure::Declined,
        SyncError::Refused(Refusal::Busy) => SyncFailure::Busy,
        SyncError::RemoteSaveFailed => SyncFailure::RemoteSaveFailed,
        SyncError::Protocol(_)
        | SyncError::Transport(_)
        | SyncError::Timeout
        | SyncError::Canceled => SyncFailure::Unreachable,
    }
}

impl Runtime {
    /// Captures the three portable guide visibility choices for an outgoing sync.
    pub fn guide_choices(&self) -> iptv_sync::GuideChoices {
        use iptv_settings::keys;
        iptv_sync::GuideChoices {
            favorites: self.setting_flag(keys::SHOW_FAVORITES),
            recent: self.setting_flag(keys::SHOW_RECENT),
            all_channels: self.setting_flag(keys::SHOW_ALL_CHANNELS),
        }
    }

    /// Only the three guide visibility choices are portable.
    pub async fn apply_guide_choices(
        self: &Rc<Self>,
        choices: iptv_sync::GuideChoices,
        generation: u64,
    ) -> bool {
        use iptv_settings::{Value, keys};
        let changes = vec![
            (
                keys::SHOW_FAVORITES.as_str(),
                Value::Bool(choices.favorites),
            ),
            (keys::SHOW_RECENT.as_str(), Value::Bool(choices.recent)),
            (
                keys::SHOW_ALL_CHANNELS.as_str(),
                Value::Bool(choices.all_channels),
            ),
        ];
        self.sync_generation() == generation
            && changes
                .iter()
                .all(|(key, _)| self.check_setting_write(key).is_ok())
            && crate::settings::save_switches(self, changes).await.is_ok()
    }
}
