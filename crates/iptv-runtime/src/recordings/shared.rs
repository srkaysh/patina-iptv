//! Owned incoming streams shared across native playback and recording. Every
//! committed provider owner remains registered and budgeted until its upstream
//! shutdown is acknowledged, independently of UI/capture lease removal.
use super::*;
use iptv_core::{live::Identity, message::key};
use iptv_net::live::{LiveInput, Validated};
use iptv_net::recording::Failure;
use std::time::Instant;

/// A stream: source, its incarnation, channel. Not the provider URL, which
/// may carry a token that changes on every resolve.
type Stream = (i64, String, String);
/// Streams remembered at most; the oldest is forgotten first.
const UNSHAREABLE: usize = 256;
/// Inputs whose first segment is still watched at most.
const WATCHED: usize = 64;
/// How long a stream stays on its provider's own transport.
const UNSHAREABLE_FOR: Duration = Duration::from_secs(30 * 60);
/// Validation failures that send a stream to its provider's own transport:
/// one segment over the limit, or two that failed their checks (a single
/// torn final packet may be a connection cut short).
const STRIKES: u8 = 2;
const PREPARATION_LOG: &str = concat!(module_path!(), "::source_preparation");

/// Streams whose first HLS segment failed validation after a shared input
/// had offered its first packets (`LiveInput::first_segment`). Such an input
/// ends; once a stream is pinned, its next preparation plays the provider's
/// own transport, as one refused before its first packets does at once.
#[derive(Default)]
pub(super) struct Unshareable {
    failures: HashMap<Stream, (u8, Instant)>,
    /// Shared inputs whose first segment is watched: where each stands
    /// (`LiveInput::validation`).
    watching: Vec<(Stream, Box<dyn Fn() -> Validated + Send>)>,
}
impl Unshareable {
    fn watch(&mut self, stream: Stream, validation: impl Fn() -> Validated + Send + 'static) {
        // Decided and abandoned inputs first; only then the oldest pending.
        self.settle();
        if self.watching.len() >= WATCHED {
            drop(self.watching.remove(0));
        }
        self.watching.push((stream, Box::new(validation)));
    }
    /// Records the watched inputs' outcomes. An input's outcome is set
    /// before its player sees it end, so the player's retry finds it here.
    /// A stream whose first segment validated starts its strikes afresh.
    fn settle(&mut self) {
        for (stream, validation) in std::mem::take(&mut self.watching) {
            match validation() {
                Validated::Pending => self.watching.push((stream, validation)),
                Validated::Abandoned => {}
                Validated::Settled(Ok(()), _) => {
                    self.failures.remove(&stream);
                }
                Validated::Settled(Err(failure), at) => self.fail(stream, failure, at),
            }
        }
    }
    /// `stream`'s first segment failed with `failure` at `at`.
    fn fail(&mut self, stream: Stream, failure: Failure, at: Instant) {
        let strikes = match failure {
            Failure::Limit => STRIKES,
            Failure::Unsupported => 1,
            _ => return,
        };
        if !self.failures.contains_key(&stream) && self.failures.len() >= UNSHAREABLE {
            let oldest = self
                .failures
                .iter()
                .min_by_key(|(_, (_, at))| *at)
                .map(|(stream, _)| stream.clone());
            if let Some(oldest) = oldest {
                self.failures.remove(&oldest);
            }
        }
        let entry = self.failures.entry(stream).or_insert((0, at));
        if at.saturating_duration_since(entry.1) >= UNSHAREABLE_FOR {
            entry.0 = 0;
        }
        *entry = (entry.0.saturating_add(strikes), entry.1.max(at));
    }
    fn pinned(&self, stream: &Stream, now: Instant) -> bool {
        self.failures.get(stream).is_some_and(|(strikes, at)| {
            *strikes >= STRIKES && now.saturating_duration_since(*at) < UNSHAREABLE_FOR
        })
    }
    /// The source changed (incarnation or configuration): start afresh.
    fn forget_source(&mut self, source: i64) {
        self.failures.retain(|(id, _, _), _| *id != source);
        self.watching.retain(|((id, _, _), _)| *id != source);
    }
}
pub(super) struct Incoming {
    pub id: u64,
    pub identity: Identity,
    pub config: SourceConfig,
    pub source: PlaySource,
    pub policy: PlaybackPolicy,
    pub input: Transport,
}
#[derive(Clone)]
pub(super) enum Transport {
    Shared(LiveInput),
    Passthrough(Arc<Passthrough>),
}
pub(super) struct Passthrough {
    url: String,
    relay: Mutex<Option<iptv_net::playback::PlaybackRelay>>,
    closing: AtomicBool,
    closed: AtomicBool,
    changed: tokio::sync::Notify,
}
#[cfg(all(test, feature = "test-support"))]
impl Passthrough {
    pub(super) fn is_live(&self) -> bool {
        self.relay
            .lock()
            .unwrap()
            .as_ref()
            .expect("passthrough relay")
            .is_live()
    }
}
impl Transport {
    fn passthrough(
        source: &PlaySource,
        policy: PlaybackPolicy,
        live: bool,
    ) -> Result<Self, iptv_net::FetchError> {
        let relay = if live {
            iptv_net::playback::PlaybackRelay::start_live_with_policy(
                &source.url,
                &source.headers,
                policy,
            )?
        } else {
            iptv_net::playback::PlaybackRelay::start_with_policy(
                &source.url,
                &source.headers,
                policy,
            )?
        };
        Ok(Self::Passthrough(Arc::new(Passthrough {
            url: relay.url().to_owned(),
            relay: Mutex::new(Some(relay)),
            closing: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
        })))
    }
    fn url(&self) -> &str {
        match self {
            Self::Shared(input) => input.url(),
            Self::Passthrough(input) => &input.url,
        }
    }
    pub(super) fn shared(&self) -> Option<&LiveInput> {
        match self {
            Self::Shared(input) => Some(input),
            Self::Passthrough(_) => None,
        }
    }
    fn is_ready(&self) -> bool {
        match self {
            Self::Shared(input) => input.is_ready(),
            Self::Passthrough(_) => true,
        }
    }
    pub(super) fn is_running(&self) -> bool {
        match self {
            Self::Shared(input) => input.is_running(),
            Self::Passthrough(input) => !input.closing.load(Ordering::Acquire),
        }
    }
    fn take_error_code(&self) -> Option<&'static str> {
        match self {
            Self::Shared(_) => None,
            Self::Passthrough(input) => input
                .relay
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|relay| relay.take_error_code()),
        }
    }
    async fn shutdown(self) {
        match self {
            Self::Shared(input) => input.shutdown().await,
            Self::Passthrough(input) => {
                let relay = input
                    .relay
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(relay) = relay {
                    input.closing.store(true, Ordering::Release);
                    // Closure is owned by a thread of its own: it outlives a
                    // retirement waiter canceled by UI teardown or another
                    // replacement, and any executor. (Spawned on one, it was
                    // lost when that executor was dropped, as a recording
                    // host restarted with new services drops the old ones',
                    // and this wait then never ended.)
                    // The flag rises and waiters wake however the closing
                    // ends: done, unwound, or never started (no thread: the
                    // relay, dropped with the closure, still stops).
                    struct Closed(Arc<Passthrough>);
                    impl Drop for Closed {
                        fn drop(&mut self) {
                            self.0.closed.store(true, Ordering::Release);
                            self.0.changed.notify_waiters();
                        }
                    }
                    let closed = Closed(input.clone());
                    let close = move || {
                        let _closed = closed;
                        // Shutdown awaits the relay thread's acknowledgement.
                        let mut builder = tokio::runtime::Builder::new_current_thread();
                        #[cfg(feature = "test-support")]
                        builder.enable_time();
                        if let Ok(runtime) = builder.build() {
                            runtime.block_on(async move {
                                #[cfg(feature = "test-support")]
                                crate::boundary_delay::wait("playback_retirement", "close", None)
                                    .await;
                                relay.shutdown().await;
                            });
                        }
                    };
                    let _ = std::thread::Builder::new()
                        .name("iptv-relay-close".into())
                        .spawn(close);
                }
                loop {
                    let changed = input.changed.notified();
                    tokio::pin!(changed);
                    changed.as_mut().enable();
                    if input.closed.load(Ordering::Acquire) {
                        break;
                    }
                    changed.await;
                }
            }
        }
    }
}
fn register_transport(
    state: &State,
    id: u64,
    identity: &Identity,
    config: &SourceConfig,
    source: &PlaySource,
    policy: &PlaybackPolicy,
    input: Transport,
) -> Arc<Incoming> {
    let incoming = Arc::new(Incoming {
        id,
        identity: identity.clone(),
        config: config.clone(),
        source: source.clone(),
        policy: policy.clone(),
        input,
    });
    if let Some(registered) = state.lock().inputs.get_mut(&id) {
        registered.lease.input = Some(incoming.clone());
        registered.lease.pending = None;
    }
    state.inputs_changed.notify_waiters();
    incoming
}
pub(super) struct Registered {
    pub lease: Lease,
    pub closing: bool,
}
impl Incoming {
    fn local_source(&self) -> PlaySource {
        let mut source = PlaySource::new(self.input.url());
        source.public_only = false;
        source
    }
}
impl Data {
    pub(super) fn retained(&self, id: u64) -> bool {
        self.viewed(id)
            || self
                .active
                .values()
                .any(|(lease, _)| lease.connection() == Some(id))
    }
    /// Whether a viewing surface, shown or suspended, holds the connection.
    pub(super) fn viewed(&self, id: u64) -> bool {
        self.viewers
            .values()
            .chain(self.suspended_viewers.values())
            .any(|lease| lease.connection() == Some(id))
    }
    fn available(&self, id: u64) -> bool {
        self.inputs
            .get(&id)
            .is_some_and(|registered| !registered.closing)
    }
    pub(super) fn shared_for(&self, source: i64, channel: &str) -> Option<Arc<Incoming>> {
        self.shared_matching(source, channel, None, |_| true)
    }
    pub(super) fn shared_for_other(
        &self,
        source: i64,
        channel: &str,
        excluding_surface: usize,
    ) -> Option<Arc<Incoming>> {
        self.shared_matching(source, channel, Some(excluding_surface), |_| true)
    }
    pub(super) fn shared_resolved(
        &self,
        identity: &Identity,
        config: &SourceConfig,
        source: &PlaySource,
        policy: &PlaybackPolicy,
    ) -> Option<Arc<Incoming>> {
        self.shared_matching(identity.source, &identity.channel, None, |incoming| {
            incoming.identity == *identity
                && incoming.config == *config
                && incoming.source == *source
                && incoming.policy == *policy
        })
    }
    fn shared_matching(
        &self,
        source: i64,
        channel: &str,
        excluding_surface: Option<usize>,
        matches: impl Fn(&Incoming) -> bool,
    ) -> Option<Arc<Incoming>> {
        let (incarnation, config) = self.scopes.get(&source)?;
        self.viewers
            .iter()
            .filter(|(surface, _)| Some(**surface) != excluding_surface)
            .map(|(_, lease)| lease)
            .chain(
                self.suspended_viewers
                    .iter()
                    .filter(|(surface, _)| Some(**surface) != excluding_surface)
                    .map(|(_, lease)| lease),
            )
            .chain(self.active.values().map(|(lease, _)| lease))
            .filter_map(|lease| lease.input.as_ref())
            .find(|incoming| {
                incoming.identity.source == source
                    && incoming.identity.channel == channel
                    && &incoming.identity.incarnation == incarnation
                    && &incoming.config == config
                    && self.available(incoming.id)
                    && incoming.input.shared().is_some()
                    && incoming.input.is_ready()
                    && incoming.input.is_running()
                    && matches(incoming)
            })
            .cloned()
    }
    fn live_capacity(
        &self,
        replacing: Option<usize>,
        source: SourceId,
        channel: &str,
    ) -> crate::model::LiveViewingCapacity {
        use crate::model::LiveViewingCapacity::{Available, Closing, Full};

        let input = replacing
            .filter(|surface| self.force_fresh.contains(surface))
            .map_or_else(
                || self.shared_for(source.0, channel),
                |surface| self.shared_for_other(source.0, channel, surface),
            )
            .map(|incoming| incoming.id);
        let wanted = self.lease(source.0);
        if self.capacity_for(&wanted, replacing, input) {
            Available
        } else if self.capacity_count(&wanted, replacing, input, false, true) {
            Closing
        } else {
            Full
        }
    }

    pub(super) fn recording_capacity(&self, request: &Request) -> bool {
        let input = self.shared_for(request.source, &request.channel);
        self.capacity_with(request.source, None, input.as_ref().map(|input| input.id))
    }
}
impl State {
    #[cfg(feature = "test-support")]
    pub(super) fn original_player_source(&self, url: &str) -> Option<PlaySource> {
        self.lock()
            .inputs
            .values()
            .filter_map(|registered| registered.lease.input.as_ref())
            .find(|incoming| incoming.input.url() == url)
            .map(|incoming| incoming.source.clone())
    }

    fn preparation_gate(&self, surface: usize) -> Arc<tokio::sync::Mutex<()>> {
        self.preparations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(surface)
            .or_insert_with(|| (CancelToken::new(), Arc::default()))
            .1
            .clone()
    }
    pub(super) fn detach_capture(&self, id: JobId) {
        if let Some((lease, _)) = self.lock().active.get_mut(&id) {
            lease.input = None;
        }
    }
    /// Registry entries remain counted while closure is in progress. Concurrent
    /// callers may join the same idempotent closure; no new consumer can attach
    /// after its closing fence is set under the accounting lock.
    pub(super) async fn retire_unused(&self) {
        loop {
            let notified = self.inputs_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let next = {
                let mut data = self.lock();
                let capturing: Vec<u64> = data
                    .active
                    .values()
                    .filter_map(|(lease, _)| lease.connection())
                    .collect();
                for lease in data.suspended_viewers.values_mut() {
                    lease.pending = None;
                    if lease
                        .input
                        .as_ref()
                        .is_some_and(|input| !capturing.contains(&input.id))
                    {
                        lease.input = None;
                    }
                }
                let id = data.inputs.keys().copied().find(|id| !data.retained(*id));
                id.map(|id| {
                    let registered = data.inputs.get_mut(&id).expect("registered input");
                    registered.closing = true;
                    registered.lease.input.clone()
                })
            };
            match next {
                None => break,
                Some(None) => notified.await,
                Some(Some(incoming)) => {
                    incoming.input.clone().shutdown().await;
                    self.lock().inputs.remove(&incoming.id);
                    self.inputs_changed.notify_waiters();
                }
            }
        }
    }
    pub(super) fn cancel_preparation(&self, surface: usize) {
        if let Some((cancel, _)) = self
            .preparations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&surface)
        {
            cancel.cancel();
        }
    }
    pub(super) fn cancel_all_preparations(&self) {
        for (cancel, _) in self
            .preparations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            cancel.cancel();
        }
    }
}
impl Runtime {
    pub(super) fn retire_previous_viewing(&self, surface: usize) {
        let state = self.recordings.shared().clone();
        let gate = state.preparation_gate(surface);
        self.services().spawn(async move {
            let _gate = gate.lock().await;
            state.retire_unused().await;
        });
    }
    /// Join superseded incoming owners before an independent native source
    /// opens, including VOD/catch-up following a shared live stream.
    pub fn retire_viewing_inputs(
        &self,
        surface: usize,
    ) -> impl std::future::Future<Output = ()> + use<> {
        let state = self.recordings.shared().clone();
        let gate = state.preparation_gate(surface);
        let services = self.services();
        #[cfg(feature = "test-support")]
        let pause = services.take_source_preparation();
        async move {
            let work = services.clone();
            let _ = services
                .spawn(async move {
                    let _gate = gate.lock().await;
                    #[cfg(feature = "test-support")]
                    if let Some(pause) = pause {
                        let _ = work.spawn_blocking(move || pause.pause()).await;
                    }
                    #[cfg(not(feature = "test-support"))]
                    let _ = work;
                    state.retire_unused().await;
                })
                .await;
        }
    }
    /// A returning viewer can retain the incoming owner still held by capture.
    /// A different channel needs its own permitted connection.
    pub fn reserve_live_viewing(&self, surface: usize, source: SourceId, channel: &str) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let mut data = self.recordings.shared().lock();
        let recovery = data.force_fresh.contains(&surface);
        let input = if recovery {
            data.shared_for_other(source.0, channel, surface)
        } else {
            data.shared_for(source.0, channel)
        };
        let mut lease = data.lease(source.0);
        // This reservation owns a slot in the new lineup. A detour swaps
        // two surfaces and a tune can reserve twice while its old relay
        // closes. Preparation still joins unused inputs before opening.
        if (surface != 0
            || !data.active.is_empty()
            || data.external_viewer.is_some()
            || !data.cast_viewers.is_empty())
            && !data.capacity_count(
                &lease,
                Some(surface),
                input.as_ref().map(|input| input.id),
                false,
                true,
            )
        {
            return false;
        }
        data.force_fresh.remove(&surface);
        self.recordings.shared().cancel_preparation(surface);
        lease.input = input;
        data.suspended_viewers.remove(&surface);
        *data.viewer_revision.entry(surface).or_default() += 1;
        data.viewers.insert(surface, lease);
        drop(data);
        self.retire_previous_viewing(surface);
        true
    }
    /// After a refused reservation: whether `surface` would fit were no
    /// recording, external player or Cast holding a connection, so that
    /// waiting for one helps. `false` when other viewing alone is in the way.
    /// `channel` is the live channel asked for, `None` for anything else.
    pub fn viewing_fits_without_claims(
        &self,
        surface: usize,
        source: SourceId,
        channel: Option<&str>,
    ) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let data = self.recordings.shared().lock();
        let input = channel.and_then(|channel| {
            if data.force_fresh.contains(&surface) {
                data.shared_for_other(source.0, channel, surface)
            } else {
                data.shared_for(source.0, channel)
            }
        });
        data.capacity_count(
            &data.lease(source.0),
            Some(surface),
            input.map(|input| input.id),
            false,
            false,
        )
    }
    /// The streams at once `source` allows now, as admission counts them:
    /// Settings' number, or with Automatic its provider's reported
    /// allowance, else 2 (#482).
    pub fn streams_at_once(&self, source: SourceId) -> u32 {
        // The guard ends with this statement: `reported_streams` takes the
        // same lock again.
        let recorded = self
            .recordings
            .shared()
            .lock()
            .provider_limits
            .get(&source.0)
            .copied();
        let observed = recorded
            .or_else(|| self.reported_streams(source))
            .filter(|n| *n > 0);
        // A number caps every playlist; a provider's lower allowance still
        // holds, as admission keeps it.
        let limit = super::connection_limit(&self.services().settings(), observed);
        observed.map_or(limit, |observed| limit.min(observed))
    }
    /// Settings' streams at once changed: every playlist's allowance
    /// follows at once, for recordings as for viewing.
    pub(crate) fn stream_limit_changed(self: &std::rc::Rc<Self>) {
        let owner = self.clone();
        self.spawn(async move {
            if let Err(error) =
                super::refresh_accounts(&owner.services(), owner.recordings.shared()).await
            {
                log::warn!("iptv recordings: streams at once not applied yet: {error}");
            }
        });
    }
    /// Whether a surface (`replacing` its own stream, or a new one) could
    /// play `channel` of `source` now within the account's streams at once:
    /// the count `prepare_live_source` admits by, a channel another surface
    /// plays sharing its connection.
    pub fn live_viewing_fits(
        &self,
        replacing: Option<usize>,
        source: SourceId,
        channel: &str,
    ) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let data = self.recordings.shared().lock();
        let input = data.shared_for(source.0, channel);
        data.capacity_with(source.0, replacing, input.as_ref().map(|input| input.id))
    }
    /// Reports whether a closing input is all that prevents this channel from fitting.
    pub fn live_viewing_capacity(
        &self,
        replacing: Option<usize>,
        source: SourceId,
        channel: &str,
    ) -> crate::model::LiveViewingCapacity {
        if self.recordings.is_detached() {
            return crate::model::LiveViewingCapacity::Full;
        }
        self.recordings
            .shared()
            .lock()
            .live_capacity(replacing, source, channel)
    }

    /// Waits briefly for account capacity to change. Callers must admit and
    /// reserve the current selection again after this returns.
    pub fn wait_for_live_viewing_capacity(
        &self,
        replacing: Option<usize>,
        source: SourceId,
        channel: String,
    ) -> impl Future<Output = ()> + use<> {
        let state = self.recordings.shared().clone();
        let services = self.services();
        async move {
            let _ = services
                .spawn(async move {
                    #[cfg(feature = "test-support")]
                    crate::boundary_delay::wait("live_viewing_capacity", "waiting", replacing)
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            let changed = state.inputs_changed.notified();
                            tokio::pin!(changed);
                            changed.as_mut().enable();
                            if state.lock().live_capacity(replacing, source, &channel)
                                != crate::model::LiveViewingCapacity::Closing
                            {
                                return;
                            }
                            changed.await;
                        }
                    })
                    .await;
                })
                .await;
        }
    }

    pub fn owns_viewing_source(&self, surface: usize, source: &PlaySource) -> bool {
        self.recordings
            .shared()
            .lock()
            .viewers
            .get(&surface)
            .and_then(|lease| lease.input.as_ref())
            .is_some_and(|input| input.input.url() == source.url)
    }
    /// Consumes the most recent upstream transport error recorded by the
    /// runtime-owned passthrough relay for `surface`, if any.
    pub fn take_viewing_error_code(&self, surface: usize) -> Option<&'static str> {
        let incoming = {
            let data = self.recordings.shared().lock();
            data.viewers
                .get(&surface)
                .and_then(|lease| lease.input.clone())
        };
        incoming.and_then(|incoming| incoming.input.take_error_code())
    }
    pub(crate) fn viewing_observed_dash(
        &self,
        source: &PlaySource,
        authority: &iptv_guide::playback::ResolutionAuthority,
    ) -> bool {
        if self.recordings.is_detached() {
            return false;
        }
        let mut expected = source.clone();
        let network = crate::native::network::adapter_config(&self.network_config());
        expected.default_header("User-Agent", &network.user_agent);
        let data = self.recordings.shared().lock();
        data.viewers.get(&0)
            .and_then(|lease| lease.input.as_ref())
            .is_some_and(|incoming| {
                incoming.identity.source == authority.source()
                    && incoming.identity.incarnation == authority.incarnation()
                    && incoming.identity.channel == authority.channel().id.as_str()
                    && &incoming.config == authority.config()
                    && incoming.source == expected
                    && data.available(incoming.id)
                    && matches!(&incoming.input, Transport::Passthrough(input)
                        if input.relay.lock().is_ok_and(|relay|
                            relay.as_ref().is_some_and(iptv_net::playback::PlaybackRelay::observed_dash)))
            })
    }

    pub fn prepare_live_source(
        &self,
        surface: usize,
        source: SourceId,
        channel: String,
        stream: PlaySource,
        authority: iptv_guide::playback::ResolutionAuthority,
    ) -> impl std::future::Future<Output = Result<PlaySource, Error>> + use<> {
        self.prepare_provider_source(surface, source, channel, stream, true, Some(authority))
    }
    /// Own HTTP VOD/catch-up/native-fallback transport without selecting HLS
    /// variants or reading ahead. Local recordings have no provider reservation.
    pub fn prepare_independent_source(
        &self,
        surface: usize,
        provider: Option<(SourceId, String)>,
        source: PlaySource,
        authority: Option<iptv_guide::playback::ResolutionAuthority>,
    ) -> impl std::future::Future<Output = Result<PlaySource, Error>> + use<> {
        let retired = self.retire_viewing_inputs(surface);
        #[cfg(feature = "test-support")]
        let local_delay = provider.is_none().then(|| {
            let phase = crate::boundary_delay::take_staged_source_preparation_phase(
                surface,
                if surface > 0 {
                    "multiview_tile"
                } else {
                    "independent"
                },
            );
            (self.services(), phase)
        });
        let prepared = provider.map(|(provider, key)| {
            self.prepare_provider_source(surface, provider, key, source.clone(), false, authority)
        });
        async move {
            retired.await;
            match prepared {
                Some(prepared) => prepared.await,
                None => {
                    #[cfg(feature = "test-support")]
                    if let Some((services, phase)) = local_delay {
                        let _ = services
                            .spawn(async move {
                                crate::boundary_delay::wait(
                                    "source_preparation",
                                    phase,
                                    Some(surface),
                                )
                                .await;
                            })
                            .await;
                    }
                    Ok(source)
                }
            }
        }
    }
    /// Prepare live transport on the recording host's owned I/O executor before
    /// publishing a native source. Original provider leases cover preparations
    /// as well as committed inputs, through acknowledged cancellation/closure.
    fn prepare_provider_source(
        &self,
        surface: usize,
        source_id: SourceId,
        channel: String,
        mut source: PlaySource,
        share: bool,
        expected: Option<iptv_guide::playback::ResolutionAuthority>,
    ) -> impl std::future::Future<Output = Result<PlaySource, Error>> + use<> {
        let attempt = log::log_enabled!(target: PREPARATION_LOG, log::Level::Debug).then(|| {
            self.recordings
                .shared()
                .next_preparation
                .fetch_add(1, Ordering::Relaxed)
        });
        let trace_preparation = move |phase: &'static str| {
            if let Some(attempt) = attempt {
                log::debug!(target: PREPARATION_LOG,
                    "attempt {attempt}, surface {surface}: {phase}");
            }
        };
        trace_preparation("requested");
        let disabled = self.recordings.is_detached()
            || self.lifecycle.shutdown_requested().get()
            || self.recordings.shared().is_stopping();
        if !disabled {
            self.start_recordings();
        }
        #[cfg(feature = "test-support")]
        let pause = share
            .then(|| self.services().take_source_preparation())
            .flatten();
        #[cfg(feature = "test-support")]
        let delay_phase = crate::boundary_delay::take_staged_source_preparation_phase(
            surface,
            if surface > 0 {
                "multiview_tile"
            } else if share {
                "live"
            } else {
                "independent"
            },
        );
        let state = self.recordings.shared().clone();
        let services = state
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|host| host.accept())
            .unwrap_or_else(|| self.services());
        let revision = state.lock().viewer_revision.get(&surface).copied();
        let cancel = CancelToken::new();
        let gate = {
            let mut slots = state
                .preparations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = slots
                .entry(surface)
                .or_insert_with(|| (CancelToken::new(), Arc::default()));
            slot.0.cancel();
            slot.0 = cancel.clone();
            slot.1.clone()
        };
        async move {
            if disabled {
                trace_preparation("disabled");
                return Err(Error::unavailable(key("Channel unavailable")));
            }
            let work = services.clone();
            let stopping = cancel.clone();
            trace_preparation("queued worker");
            let task = services.spawn(async move {
                #[cfg(test)]
                if let Some(arrived) = state.preparation_arrivals.lock().unwrap().remove(&surface) {
                    let _ = arrived.send(());
                }
                trace_preparation("waiting for surface gate");
                let _gate = gate.lock().await;
                trace_preparation("acquired surface gate");
                #[cfg(feature = "test-support")]
                if let Some(pause) = pause {
                    let _ = work.spawn_blocking(move || pause.pause()).await;
                }
                let result = async {
                    trace_preparation("retiring unused inputs");
                    state.retire_unused().await;
                    trace_preparation("unused inputs retired");
                    if stopping.is_canceled() || revision.is_none() {
                        return Err(Error::unavailable(key("Channel unavailable")));
                    }
                    let member = ContentId::from_stored(channel.clone());
                    let expected_member = member.clone();
                    trace_preparation("reading source authority");
                    let authority_read = work
                        .read(move |store| {
                            if !store.source_policy(source_id)?.enabled {
                                return Err(iptv_store_sqlite::StoreError::Unavailable(key(
                                    "Channel unavailable",
                                )));
                            }
                            let authority = if share || expected.is_some() {
                                let stored = store.channel(source_id, &member)?.ok_or(
                                    iptv_store_sqlite::StoreError::Unavailable(key(
                                        "Channel unavailable",
                                    )),
                                )?;
                                Some((stored.channel, stored.blocked))
                            } else {
                                None
                            };
                            let stored = store
                                .source(source_id)?
                                .ok_or(iptv_store_sqlite::StoreError::SourceNotFound(source_id))?;
                            if expected.as_ref().is_some_and(|expected| {
                                expected.source() != source_id.0
                                    || expected.channel().id != member
                                    || expected.incarnation() != stored.incarnation
                                    || expected.config() != &stored.source.config
                                    || authority
                                        .as_ref()
                                        .is_none_or(|(channel, _)| channel != expected.channel())
                            }) {
                                return Err(iptv_store_sqlite::StoreError::Unavailable(key(
                                    "Channel unavailable",
                                )));
                            }
                            Ok((stored.incarnation, stored.source.config, authority))
                        })
                        .await;
                    trace_preparation("source authority read returned");
                    let (incarnation, config, authority) = authority_read?;
                    let identity = Identity {
                        source: source_id.0,
                        incarnation: incarnation.clone(),
                        channel,
                    };
                    let net = crate::native::network::adapter_config(
                        &crate::settings::network_config(&work.settings()),
                    );
                    source.default_header("User-Agent", &net.user_agent);
                    let policy = PlaybackPolicy {
                        tunnel: None,
                        public_only: source.public_only,
                        allow_https_downgrade: source.allow_https_downgrade,
                        extra_roots_der: net.extra_roots_der,
                        #[cfg(debug_assertions)]
                        allow_private_fixture: net.allow_private_fixture,
                    };
                    {
                        let mut data = state.lock();
                        if data
                            .source_incarnations
                            .get(&source_id.0)
                            .is_some_and(|old| old != &incarnation)
                            || data.scopes.get(&source_id.0).is_some_and(|scope| {
                                scope != &(incarnation.clone(), config.clone())
                            })
                        {
                            data.provider_limits.remove(&source_id.0);
                            data.unshareable.forget_source(source_id.0);
                        }
                        data.source_incarnations
                            .insert(source_id.0, incarnation.clone());
                        let limit = connection_limit(
                            &work.settings(),
                            data.provider_limits.get(&source_id.0).copied(),
                        );
                        data.limits.insert(source_id.0, limit);
                        data.accounts.insert(source_id.0, account(&config));
                        data.scopes
                            .insert(source_id.0, (incarnation.clone(), config.clone()));
                    }
                    let existing = {
                        let data = state.lock();
                        share
                            .then(|| data.shared_resolved(&identity, &config, &source, &policy))
                            .flatten()
                    };
                    let mut created = None;
                    let incoming = if let Some(existing) = existing {
                        Some(existing)
                    } else {
                        {
                            let mut data = state.lock();
                            if data.viewer_revision.get(&surface).copied() != revision
                                || stopping.is_canceled()
                            {
                                return Err(Error::unavailable(key("Channel unavailable")));
                            }
                            if let Some(lease) = data.viewers.get_mut(&surface) {
                                lease.input = None;
                                lease.pending = None;
                            }
                        }
                        trace_preparation("retiring replaced input");
                        state.retire_unused().await;
                        trace_preparation("replaced input retired");
                        let id = state.next_input.fetch_add(1, Ordering::Relaxed) + 1;
                        {
                            let mut data = state.lock();
                            let mut wanted = data.lease(source_id.0);
                            wanted.account = account(&config);
                            if !data.capacity_for(&wanted, Some(surface), None) {
                                return Err(Error::unavailable(key(
                                    "No provider connection available; check Streams at once",
                                )));
                            }
                            if data.viewer_revision.get(&surface).copied() != revision
                                || stopping.is_canceled()
                            {
                                return Err(Error::unavailable(key("Channel unavailable")));
                            }
                            if !data.viewers.contains_key(&surface) {
                                return Err(Error::unavailable(key("Channel unavailable")));
                            }
                            let mut lease = data.lease(source_id.0);
                            lease.account = account(&config);
                            lease.pending = Some(id);
                            data.viewers.insert(surface, lease.clone());
                            data.inputs.insert(
                                id,
                                Registered {
                                    lease,
                                    closing: false,
                                },
                            );
                        }
                        created = Some(id);
                        let mut incoming = None;
                        let asked = std::time::Instant::now();
                        let stream = (
                            source_id.0,
                            identity.incarnation.clone(),
                            identity.channel.clone(),
                        );
                        let shareable = {
                            let mut data = state.lock();
                            data.unshareable.settle();
                            !data.unshareable.pinned(&stream, asked)
                        };
                        if share
                            && shareable
                            && !iptv_net::playback::is_dash_url(&source.url)
                            && let Ok(input) = LiveInput::begin_with_cancel(
                                &source.url,
                                &source.headers,
                                policy.clone(),
                                stopping.clone(),
                            )
                        {
                            let shared = register_transport(
                                &state,
                                id,
                                &identity,
                                &config,
                                &source,
                                &policy,
                                Transport::Shared(input),
                            );
                            trace_preparation("waiting for shared input readiness");
                            if shared
                                .input
                                .shared()
                                .expect("shared probe")
                                .ready()
                                .await
                                .is_ok()
                            {
                                trace_preparation("shared input ready");
                                // The provider's first packets (a cold
                                // start's first stream; `startup.rs`).
                                work.mark(
                                    "live input ready",
                                    format_args!("{} ms", asked.elapsed().as_millis()),
                                );
                                // The player opens with the first packets; a
                                // first segment that then fails validation
                                // ends this input, and the player's retry
                                // may fall back to the provider's own
                                // transport (`Unshareable`).
                                let validation =
                                    shared.input.shared().expect("shared probe").validation();
                                state
                                    .lock()
                                    .unshareable
                                    .watch(stream, move || validation.state());
                                incoming = Some(shared);
                            } else {
                                trace_preparation("closing failed shared input");
                                shared.input.clone().shutdown().await;
                                trace_preparation("failed shared input closed");
                            }
                        }
                        if incoming.is_none()
                            && !stopping.is_canceled()
                            && let Ok(input) =
                                Transport::passthrough(&source, policy.clone(), share)
                        {
                            incoming = Some(register_transport(
                                &state, id, &identity, &config, &source, &policy, input,
                            ));
                        }
                        if incoming.is_none() {
                            // A failed/canceled actual owner stays registered until
                            // retire_unused joins it; a protocol with no owner can
                            // release its provisional reservation immediately.
                            let empty = state
                                .lock()
                                .inputs
                                .get(&id)
                                .is_some_and(|registered| registered.lease.input.is_none());
                            if empty {
                                state.lock().inputs.remove(&id);
                                state.inputs_changed.notify_waiters();
                            }
                        }
                        incoming
                    };
                    trace_preparation("validating source authority");
                    let valid = work
                        .read(move |store| {
                            Ok(store.source_policy(source_id)?.enabled
                                && store.source_incarnation(source_id)? == incarnation
                                && store
                                    .source(source_id)?
                                    .is_some_and(|stored| stored.source.config == config)
                                && authority.is_none_or(|expected| {
                                    store
                                        .channel(source_id, &expected_member)
                                        .ok()
                                        .flatten()
                                        .is_some_and(|stored| {
                                            (stored.channel, stored.blocked) == expected
                                        })
                                }))
                        })
                        .await
                        .unwrap_or(false);
                    trace_preparation("source authority validation returned");
                    let installed = {
                        let mut data = state.lock();
                        let available = incoming
                            .as_ref()
                            .is_none_or(|input| data.available(input.id));
                        let current = valid
                            && available
                            && !stopping.is_canceled()
                            && data.viewer_revision.get(&surface).copied() == revision;
                        match data.viewers.get_mut(&surface).filter(|lease| {
                            lease.source == source_id.0
                                && (created.is_none() || lease.pending == created)
                        }) {
                            Some(lease) if current => {
                                lease.input = incoming.clone();
                                lease.pending = None;
                                true
                            }
                            _ => false,
                        }
                    };
                    // Unsuccessful/stale preparations remain in the registry until
                    // this join, even when another surface now uses the old account.
                    if !installed || incoming.is_none() {
                        trace_preparation("retiring uninstalled inputs");
                        state.retire_unused().await;
                        trace_preparation("uninstalled inputs retired");
                    }
                    if !installed {
                        return Err(Error::unavailable(key("Channel unavailable")));
                    }
                    Ok(incoming.map_or(source, |incoming| incoming.local_source()))
                }
                .await;
                if result.is_err() {
                    {
                        let mut data = state.lock();
                        // A failed preparation relinquishes only its own lease.
                        // A newer reservation and any capture retain ownership.
                        if data.viewer_revision.get(&surface).copied() == revision
                            && let Some(lease) = data.viewers.get_mut(&surface)
                        {
                            lease.input = None;
                            lease.pending = None;
                        }
                    }
                    trace_preparation("retiring failed preparation inputs");
                    state.retire_unused().await;
                    trace_preparation("failed preparation inputs retired");
                }
                trace_preparation(if result.is_ok() {
                    "worker prepared source"
                } else {
                    "worker refused source"
                });
                drop(_gate);
                #[cfg(feature = "test-support")]
                crate::boundary_delay::wait_cancellable(
                    "source_preparation",
                    delay_phase,
                    Some(surface),
                    stopping.canceled(),
                )
                .await;
                result
            });
            struct Cancel(CancelToken);
            impl Drop for Cancel {
                fn drop(&mut self) {
                    self.0.cancel();
                }
            }
            let _cancel = Cancel(cancel);
            let result = task.await;
            trace_preparation("worker reply received");
            result.map_err(|_| Error::unavailable(key("Channel unavailable")))?
        }
    }
}

#[cfg(test)]
mod unshareable_tests {
    use super::*;
    #[test]
    fn unshareable_streams_need_two_strikes_and_expire() {
        let stream = |channel: &str| (1, "incarnation".to_owned(), channel.to_owned());
        let at = Instant::now();
        let mut set = Unshareable::default();
        set.fail(stream("a"), Failure::Unsupported, at);
        assert!(
            !set.pinned(&stream("a"), at),
            "one torn segment is not enough"
        );
        set.fail(stream("a"), Failure::Unsupported, at);
        assert!(set.pinned(&stream("a"), at));
        assert!(
            !set.pinned(&stream("a"), at + UNSHAREABLE_FOR),
            "it expires"
        );
        set.fail(stream("a"), Failure::Unsupported, at + UNSHAREABLE_FOR);
        assert!(
            !set.pinned(&stream("a"), at + UNSHAREABLE_FOR),
            "an expired stream starts its strikes afresh"
        );
        set.fail(stream("b"), Failure::Limit, at);
        assert!(
            set.pinned(&stream("b"), at),
            "one oversized segment pins it"
        );
        set.fail(stream("c"), Failure::Network, at);
        set.fail(stream("c"), Failure::Network, at);
        assert!(!set.pinned(&stream("c"), at), "network failures never pin");
        set.forget_source(1);
        assert!(
            !set.pinned(&stream("b"), at),
            "a changed source starts afresh"
        );
        for n in 0..=UNSHAREABLE {
            set.fail(
                stream(&n.to_string()),
                Failure::Limit,
                at + Duration::from_secs(n as u64),
            );
        }
        assert_eq!(set.failures.len(), UNSHAREABLE, "bounded");
        assert!(
            !set.pinned(&stream("0"), at),
            "the oldest is forgotten first"
        );
        assert!(set.pinned(&stream("1"), at + Duration::from_secs(1)));
    }

    /// A watched input's state, as a test sets it.
    fn input(state: Validated) -> (Arc<Mutex<Validated>>, impl Fn() -> Validated + Send) {
        let shared = Arc::new(Mutex::new(state));
        let read = shared.clone();
        (shared, move || *read.lock().unwrap())
    }

    #[test]
    fn a_validated_first_segment_clears_earlier_strikes() {
        let stream = || (1, "incarnation".to_owned(), "a".to_owned());
        let at = Instant::now();
        let mut set = Unshareable::default();
        let (_, torn) = input(Validated::Settled(Err(Failure::Unsupported), at));
        set.watch(stream(), torn);
        let (_, healthy) = input(Validated::Settled(Ok(()), at));
        set.watch(stream(), healthy);
        set.settle();
        set.fail(stream(), Failure::Unsupported, at);
        assert!(
            !set.pinned(&stream(), at),
            "a strike before a good segment does not count"
        );
    }

    #[test]
    fn abandoned_inputs_leave_the_watch_and_never_evict_a_live_one() {
        let stream = |n: usize| (1, "incarnation".to_owned(), n.to_string());
        let at = Instant::now();
        let mut set = Unshareable::default();
        let (live, pending) = input(Validated::Pending);
        set.watch(stream(0), pending);
        for n in 1..WATCHED * 2 {
            let (_, abandoned) = input(Validated::Abandoned);
            set.watch(stream(n), abandoned);
        }
        set.settle();
        assert_eq!(set.watching.len(), 1, "only the live input is watched");
        *live.lock().unwrap() = Validated::Settled(Err(Failure::Limit), at);
        set.settle();
        assert!(set.pinned(&stream(0), at), "its later failure still counts");
    }

    #[test]
    fn a_failure_expires_from_when_it_happened() {
        let stream = || (1, "incarnation".to_owned(), "a".to_owned());
        let at = Instant::now();
        let mut set = Unshareable::default();
        let (_, oversized) = input(Validated::Settled(Err(Failure::Limit), at));
        set.watch(stream(), oversized);
        // Settled at the next preparation, two hours on.
        let later = at + Duration::from_secs(2 * 3600);
        set.settle();
        assert!(set.pinned(&stream(), at));
        assert!(
            !set.pinned(&stream(), later),
            "expired 30 minutes after the failure, not after it was read"
        );
        // An older failure read late does not move a newer one's time.
        set.fail(stream(), Failure::Limit, at + Duration::from_secs(60));
        set.fail(stream(), Failure::Unsupported, at);
        assert!(set.pinned(&stream(), at + UNSHAREABLE_FOR + Duration::from_secs(30)));
    }
}
