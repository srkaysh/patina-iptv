//! A per-player loopback transport. Every upstream fetch, including redirects
//! and HLS/DASH subresources, scopes the stream's headers to the original
//! stream's origin: another origin gets only what `crate::cross_origin`
//! allows. Players receive no identity headers. Media bodies stream; only
//! manifests are buffered (at most 2 MiB). Dropping the owner cancels every
//! open fetch.
//!
//! The relay serves only requests that name its capability, a random path.
//! A peer has a second to send it (`UNAUTHENTICATED`) and is cut off as
//! soon as its first bytes cannot become such a request (`admit`).
//! Absolute-form HTTP requests are admitted only when they name this
//! relay and its capability. This does not constrain requests a player
//! makes directly; manifest rewriting remains the native load boundary.

use std::{
    collections::{
        BTreeMap, HashMap,
        hash_map::{Entry, RandomState},
    },
    hash::BuildHasher,
    io,
    net::{IpAddr, SocketAddr, TcpListener},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, oneshot, watch},
    time::Instant,
};

pub(crate) use hls::in_band_closed_captions;

use crate::{
    FetchError, FetchErrorKind, cross_origin,
    redirect::{self, Prepared},
};

#[cfg(test)]
use tokio::net::TcpStream;

const UPSTREAM_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// Idle downstream write deadline for finite responses, headers, and manifests.
const DOWNSTREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
/// Idle downstream write deadline for unbounded live streams. Live players can
/// legitimately pause reading past 15 s while playing out a bursty startup or
/// multi-segment buffer; this remains bounded so dead consumers still clean up.
const LIVE_DOWNSTREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MANIFEST: usize = 2 * 1024 * 1024;
const MAX_REQUEST: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 12;
/// How long a connection may hold one of the [`MAX_CONNECTIONS`] slots
/// before it has shown the capability. The player is on this machine and
/// sends its request at once; any other local process gets no more.
const UNAUTHENTICATED: Duration = Duration::from_secs(1);
/// How long the player has for the whole request head.
const REQUEST_HEAD: Duration = Duration::from_secs(15);
const EXTERNAL_ADMISSION_TIMEOUT: Duration = Duration::from_secs(12);

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static INLINE_RELAY_RUNTIME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// A loopback port the next relays of this thread bind instead of an
    /// ephemeral one, to start a relay on a port an earlier relay held.
    static RELAY_PORT: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
struct RelayPortGuard;

#[cfg(test)]
impl Drop for RelayPortGuard {
    fn drop(&mut self) {
        RELAY_PORT.with(|port| port.set(0));
    }
}

/// Binds this thread's relays to loopback `port` until the guard is dropped.
#[cfg(test)]
fn use_relay_port(port: u16) -> RelayPortGuard {
    RELAY_PORT.with(|slot| slot.set(port));
    RelayPortGuard
}

#[cfg(test)]
thread_local! {
    static ON_WORKER_START: std::cell::RefCell<Option<Box<dyn FnOnce() + Send>>> =
        const { std::cell::RefCell::new(None) };
}

/// While alive on a `current_thread` tokio runtime (such as `#[tokio::test(start_paused = true)]`),
/// `PlaybackRelay` runs its accept/proxy loop on the current runtime instead of spawning an OS
/// thread with a separate real-time runtime, so virtual-time tests share one clock across the
/// relay, `LiveInput`, and in-process mock providers.
#[cfg(any(test, feature = "test-support"))]
pub struct InlineRelayGuard(bool);

#[cfg(any(test, feature = "test-support"))]
impl Drop for InlineRelayGuard {
    fn drop(&mut self) {
        INLINE_RELAY_RUNTIME.with(|flag| flag.set(self.0));
    }
}

/// Enables inline relay execution on the current tokio runtime until the returned guard is dropped.
#[cfg(any(test, feature = "test-support"))]
pub fn use_inline_relay_runtime() -> InlineRelayGuard {
    let prev = INLINE_RELAY_RUNTIME.with(|flag| flag.replace(true));
    InlineRelayGuard(prev)
}

/// Provenance of the original playable URL. A trusted URL authorizes only its
/// exact origin; derived or redirected resources still require public hosts.
#[derive(Clone, PartialEq, Eq)]
pub struct PlaybackPolicy {
    /// Route upstream requests only. Player and recording hops stay local.
    pub tunnel: Option<crate::tunnel::Route>,
    pub public_only: bool,
    /// Opt-in to follow HTTPS-to-HTTP redirects on media streams.
    pub allow_https_downgrade: bool,
    /// DER certificates trusted in addition to the Mozilla roots: the
    /// client's [`crate::NetConfig::extra_roots_der`]. A server whose
    /// certificate needs one of them imports; without them here it would
    /// then fail to play.
    pub extra_roots_der: Vec<Vec<u8>>,
    #[cfg(debug_assertions)]
    pub allow_private_fixture: bool,
}
impl Default for PlaybackPolicy {
    fn default() -> Self {
        Self {
            tunnel: None,
            public_only: true,
            allow_https_downgrade: false,
            extra_roots_der: Vec::new(),
            #[cfg(debug_assertions)]
            allow_private_fixture: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelayError {
    Fetch(FetchErrorKind),
    HttpsDowngrade,
}

/// Owns the lifetime of one stream and all of its adaptive subresources.
/// Its URL is a random capability, never logged or persisted.
pub struct PlaybackRelay {
    requests: Arc<std::sync::atomic::AtomicU64>,
    url: String,
    prefix: String,
    source_url: String,
    url_auth: Option<HeaderValue>,
    cookies: Arc<OriginCookies>,
    stop: Option<oneshot::Sender<()>>,
    cancel_inflight: tokio::sync::mpsc::UnboundedSender<oneshot::Sender<()>>,
    closed: Option<oneshot::Receiver<()>>,
    headers: Arc<Mutex<HeaderMap>>,
    error: Arc<Mutex<Option<RelayError>>>,
    dash_root: Arc<Mutex<DashRoot>>,
    #[cfg(any(test, feature = "test-support"))]
    write_timeouts: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "test-support"))]
    retired: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    live: bool,
}

struct RelayClosed {
    done: Option<oneshot::Sender<()>>,
    #[cfg(any(test, feature = "test-support"))]
    retired: Arc<AtomicBool>,
}

impl Drop for RelayClosed {
    fn drop(&mut self) {
        #[cfg(any(test, feature = "test-support"))]
        self.retired.store(true, Ordering::Release);
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

impl RelayClosed {
    fn spawn(self, future: impl Future<Output = ()> + Send + 'static) -> Result<(), FetchError> {
        #[cfg(any(test, feature = "test-support"))]
        if INLINE_RELAY_RUNTIME.with(|flag| flag.get())
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                // The caller's runtime still owns any pooled connections.
                let _closed = self;
                future.await;
            });
            return Ok(());
        }

        std::thread::Builder::new()
            .name("iptv-playback-http".into())
            .spawn(move || {
                self.run_worker(future, || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                });
            })
            .map_err(io_error)?;
        Ok(())
    }

    fn run_worker(
        self,
        future: impl Future<Output = ()>,
        build_runtime: impl FnOnce() -> io::Result<tokio::runtime::Runtime>,
    ) {
        let _closed = self;
        let future = future;
        let Ok(runtime) = build_runtime() else {
            return;
        };
        runtime.block_on(future);
        // Drop tasks that own pooled sockets before sending the acknowledgement.
        // A blocking resolver may still be inside getaddrinfo indefinitely.
        runtime.shutdown_background();
    }
}

/// Observes whether a [`PlaybackRelay`] has reached its retirement acknowledgement.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct RelayRetirement(Arc<AtomicBool>);

#[cfg(any(test, feature = "test-support"))]
impl RelayRetirement {
    /// Returns `true` when the relay worker acknowledges retirement.
    pub fn is_retired(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Manifest type advertised to a Cast receiver before upstream admission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CastRelayFormat {
    #[default]
    Hls,
    Dash,
}

impl CastRelayFormat {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Hls => "application/x-mpegURL",
            Self::Dash => "application/dash+xml",
        }
    }

    fn root_path(self) -> &'static str {
        match self {
            Self::Hls => "stream.m3u8",
            Self::Dash => "stream.mpd",
        }
    }
}

#[derive(Clone, Copy)]
struct ExternalNetwork {
    listen: SocketAddr,
    peer: Option<IpAddr>,
    format: CastRelayFormat,
}

struct Session {
    #[cfg(test)]
    memory_manifest_slots: Option<Semaphore>,
    lan: bool,
    cast_peer: Option<IpAddr>,
    requests: Arc<std::sync::atomic::AtomicU64>,
    prefix: String,
    /// `http://127.0.0.1:<port>`: how a request names this relay when the
    /// player uses it as its proxy.
    proxy: String,
    /// `/<token>/`: the capability, as a request names it.
    path: String,
    root: Url,
    root_requests: AtomicU64,
    media3: bool,
    live: bool,
    opaque: Option<Mutex<OpaqueRoutes>>,
    dash_cast: Option<Mutex<dash_cast::Routes>>,
    external_gate: Option<ExternalGate>,
    headers: Arc<Mutex<HeaderMap>>,
    error: Arc<Mutex<Option<RelayError>>>,
    dash_root: Arc<Mutex<DashRoot>>,
    client: reqwest::Client,
    public_client: reqwest::Client,
    local: Option<String>,
    policy: PlaybackPolicy,
    #[cfg(any(test, feature = "test-support"))]
    write_timeouts: Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Default)]
struct DashRoot {
    observed_request: u64,
    observed: bool,
    clocks: Vec<Url>,
    save_for_retry: bool,
    saved: Option<DashRetry>,
}

struct DashRetry {
    until: Instant,
    body: Vec<u8>,
    clocks: Vec<Url>,
    armed: bool,
}

impl DashRoot {
    fn observe(&mut self, request: u64, manifest: Option<(&[u8], Vec<Url>)>) {
        if request <= self.observed_request {
            return;
        }
        self.observed_request = request;
        self.observed = manifest.is_some();
        let Some((body, clocks)) = manifest else {
            self.clocks.clear();
            self.saved = None;
            return;
        };
        self.clocks = clocks;
        if body.len() > MAX_MANIFEST {
            self.saved = None;
        } else if std::mem::take(&mut self.save_for_retry) || self.saved.is_some() {
            let armed = self.saved.as_ref().is_some_and(|saved| saved.armed);
            self.saved = Some(DashRetry {
                until: Instant::now() + Duration::from_secs(3),
                body: body.to_vec(),
                clocks: self.clocks.clone(),
                armed,
            });
        }
    }

    fn take_retry(&mut self) -> Option<Vec<u8>> {
        let retry = self.saved.as_ref()?;
        if Instant::now() > retry.until {
            self.saved = None;
        } else if retry.armed {
            let retry = self.saved.take()?;
            self.clocks = retry.clocks;
            return Some(retry.body);
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExternalState {
    Waiting,
    Pending(tokio::time::Instant),
    Allowed,
    Refused,
}

struct ExternalGate(watch::Sender<ExternalState>, Arc<AtomicBool>);
impl ExternalGate {
    async fn admit(&self) -> bool {
        self.0.send_if_modified(|state| {
            if *state == ExternalState::Waiting {
                self.1.store(true, Ordering::Release);
                *state = ExternalState::Pending(
                    tokio::time::Instant::now() + EXTERNAL_ADMISSION_TIMEOUT,
                );
                true
            } else {
                false
            }
        });
        let mut received = self.0.subscribe();
        let state = *received.borrow();
        if let ExternalState::Pending(deadline) = state {
            let _ = tokio::time::timeout_at(
                deadline,
                received.wait_for(|state| !matches!(state, ExternalState::Pending(_))),
            )
            .await;
            // The first request's deadline is shared by every request. A
            // refused session cannot be reactivated by a late handoff.
            self.0.send_if_modified(|state| {
                if *state == ExternalState::Pending(deadline) {
                    *state = ExternalState::Refused;
                    true
                } else {
                    false
                }
            });
        }
        *received.borrow() == ExternalState::Allowed
    }

    fn expire_if_unused(&self) {
        self.0.send_if_modified(|state| {
            if *state == ExternalState::Waiting {
                *state = ExternalState::Refused;
                true
            } else {
                false
            }
        });
    }
}

impl Drop for ExternalGate {
    fn drop(&mut self) {
        self.0.send_replace(ExternalState::Refused);
    }
}

/// Wait for the external application to request the stream before permitting
/// an upstream connection. Dropping it denies the recorded request.
pub struct ExternalAdmission(watch::Sender<ExternalState>, Arc<AtomicBool>);
impl ExternalAdmission {
    /// Whether this relay ever accepted a request from the selected player.
    pub fn received_request(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    pub async fn connected(&mut self) -> bool {
        let mut state = self.0.subscribe();
        state
            .wait_for(|state| *state != ExternalState::Waiting)
            .await
            .is_ok_and(|state| matches!(*state, ExternalState::Pending(_)))
    }

    /// Grants a connected player access while its admission is still pending.
    pub fn allow(self) -> bool {
        let mut granted = false;
        self.0.send_if_modified(|state| {
            if let ExternalState::Pending(deadline) = *state
                && tokio::time::Instant::now() < deadline
            {
                *state = ExternalState::Allowed;
                granted = true;
                true
            } else {
                false
            }
        });
        granted
    }
}

impl Drop for ExternalAdmission {
    fn drop(&mut self) {
        self.0.send_if_modified(|state| {
            if matches!(*state, ExternalState::Waiting | ExternalState::Pending(_)) {
                *state = ExternalState::Refused;
                true
            } else {
                false
            }
        });
    }
}

/// The external player sees local capabilities. Provider addresses and
/// authentication headers stay inside the relay that resolved them.
#[derive(Default)]
struct OpaqueRoutes {
    hash: RandomState,
    targets: HashMap<String, OpaqueRoute>,
    bytes: usize,
    root_is_playlist: bool,
}

struct OpaqueRoute {
    target: OpaqueTarget,
    rolling: Option<RollingRoute>,
}

struct RollingRoute {
    owner: Arc<str>,
    window: hls::MediaWindow,
    expires: Option<Instant>,
}

impl OpaqueRoute {
    fn expired(&self, now: Instant) -> bool {
        self.rolling
            .as_ref()
            .and_then(|rolling| rolling.expires)
            .is_some_and(|deadline| now >= deadline)
    }
}

impl RollingRoute {
    fn precedes(&self, window: hls::MediaWindow) -> bool {
        // A delta update can omit routes that are still inside its media
        // window. Retire only when the entire window that named them is older.
        let prior = if window.skips_segments() {
            self.window.last_sequence
        } else {
            self.window.sequence
        };
        prior < window.sequence
    }
}

#[derive(Clone)]
struct OpaqueTarget {
    key: bool,
    url: Url,
    playlist: bool,
}

const MAX_OPAQUE_ROUTES: usize = 16_384;
const MAX_OPAQUE_BYTES: usize = 8 * 1024 * 1024;
const MAX_OPAQUE_URL: usize = 16 * 1024;

struct RouteBatch {
    hash: RandomState,
    owner: Arc<str>,
    targets: HashMap<String, OpaqueTarget>,
    bytes: usize,
}

impl RouteBatch {
    fn new(hash: RandomState, owner: &str) -> Self {
        Self {
            hash,
            owner: Arc::from(owner),
            targets: HashMap::new(),
            bytes: 0,
        }
    }

    fn add(&mut self, key: bool, url: Url, playlist: bool) -> Result<String, FetchError> {
        let len = url.as_str().len();
        if len > MAX_OPAQUE_URL {
            return Err(invalid("Playback link exceeds limit"));
        }
        let suffix = media_suffix(&url);
        let playlist = !key && (playlist || suffix == ".m3u8");
        // Playlist aliases stay stable across rendition reports in either
        // direction. Media aliases belong to the playlist that emitted them.
        let owner = (!playlist).then_some(self.owner.as_ref());
        let id = format!(
            "{:016x}{suffix}",
            self.hash.hash_one((owner, key, url.as_str()))
        );
        if let Some(existing) = self.targets.get_mut(&id) {
            if existing.key != key || existing.url != url {
                return Err(invalid("Playback link collision"));
            }
            existing.playlist |= playlist;
            return Ok(id);
        }
        if self.targets.len() >= MAX_OPAQUE_ROUTES || self.bytes + len > MAX_OPAQUE_BYTES {
            return Err(invalid("Playback playlist exceeds route capacity"));
        }
        self.bytes += len;
        self.targets
            .insert(id.clone(), OpaqueTarget { key, url, playlist });
        Ok(id)
    }
}

impl OpaqueRoutes {
    fn publish(
        &mut self,
        batch: RouteBatch,
        window: Option<hls::MediaWindow>,
    ) -> Result<(), FetchError> {
        let now = Instant::now();
        let mut count = self.targets.len();
        let mut bytes = self.bytes;
        for (id, target) in &batch.targets {
            if let Some(prior) = self.targets.get(id) {
                if prior.target.key != target.key
                    || prior.target.url != target.url
                    || prior
                        .rolling
                        .as_ref()
                        .is_some_and(|rolling| rolling.owner != batch.owner)
                {
                    return Err(invalid("Playback link collision"));
                }
            } else {
                count += 1;
                bytes += target.url.as_str().len();
            }
        }
        if let Some(window) = window {
            // An upstream window can confirm a removal even when the relay
            // has no room to serve it. Keep the old route available for the
            // RFC 8216 §6.2.2 grace period so a later reload can make room.
            for (id, route) in &mut self.targets {
                if let Some(rolling) = &mut route.rolling
                    && rolling.owner == batch.owner
                    && rolling.expires.is_none()
                    && rolling.precedes(window)
                    && !batch.targets.contains_key(id)
                {
                    rolling.expires = now.checked_add(rolling.window.availability);
                }
            }
        }
        if count > MAX_OPAQUE_ROUTES || bytes > MAX_OPAQUE_BYTES {
            let reclaim = |id: &str, route: &OpaqueRoute| {
                route.expired(now) && !batch.targets.contains_key(id)
            };
            for (id, route) in &self.targets {
                if reclaim(id, route) {
                    count -= 1;
                    bytes -= route.target.url.as_str().len();
                }
            }
            if count > MAX_OPAQUE_ROUTES || bytes > MAX_OPAQUE_BYTES {
                return Err(invalid("Playback playlist exceeds route capacity"));
            }
            self.targets.retain(|id, route| !reclaim(id, route));
        }
        if let Some(window) = window.filter(|window| window.skips_segments()) {
            for (id, route) in &mut self.targets {
                if let Some(rolling) = &mut route.rolling
                    && rolling.owner == batch.owner
                    && window.carries(rolling.window)
                    && !batch.targets.contains_key(id)
                {
                    rolling.window.availability =
                        rolling.window.availability.max(window.availability);
                }
            }
        }
        for (id, target) in batch.targets {
            match self.targets.entry(id) {
                Entry::Vacant(entry) => {
                    let rolling = window
                        .filter(|_| !target.playlist)
                        .map(|window| RollingRoute {
                            owner: batch.owner.clone(),
                            window,
                            expires: None,
                        });
                    entry.insert(OpaqueRoute { target, rolling });
                }
                Entry::Occupied(mut entry) => {
                    let route = entry.get_mut();
                    route.target.playlist |= target.playlist;
                    if route.target.playlist || window.is_none() {
                        route.rolling = None;
                    } else if let Some((rolling, window)) = route.rolling.as_mut().zip(window) {
                        rolling.window.sequence = rolling.window.sequence.max(window.sequence);
                        rolling.window.last_sequence =
                            rolling.window.last_sequence.max(window.last_sequence);
                        rolling.window.availability =
                            rolling.window.availability.max(window.availability);
                        rolling.expires = None;
                    }
                }
            }
        }
        self.bytes = bytes;
        Ok(())
    }

    fn target(&self, id: &str) -> Option<OpaqueTarget> {
        self.targets.get(id).map(|route| route.target.clone())
    }

    fn note_playlist(&mut self, route: &str, root: bool) {
        if root {
            self.root_is_playlist = true;
        } else if let Some(route) = self.targets.get_mut(route) {
            route.target.playlist = true;
            route.rolling = None;
        }
    }
}

fn media_suffix(url: &Url) -> &'static str {
    match url
        .path()
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("m3u8") => ".m3u8",
        Some("ts") => ".ts",
        Some("mp4") => ".mp4",
        Some("m4s") => ".m4s",
        Some("aac") => ".aac",
        _ => "",
    }
}

/// Cookie persistence is restricted to the exact stream origin, not merely
/// its domain (ordinary cookie jars intentionally ignore ports).
#[derive(Debug)]
struct OriginCookies {
    origin: url::Origin,
    jar: Mutex<cookie_store::CookieStore>,
    seeded: Mutex<Vec<String>>,
}
impl reqwest::cookie::CookieStore for OriginCookies {
    fn set_cookies(&self, cookies: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        if url.origin() == self.origin {
            for cookie in cookies {
                if let Ok(value) = cookie.to_str() {
                    self.insert(value, url);
                }
            }
        }
    }
    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        if self.seeded.is_poisoned() {
            return None;
        }
        if url.origin() == self.origin {
            let jar = self.jar.lock().ok()?;
            let value = jar
                .get_request_values(url)
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; ");
            (!value.is_empty())
                .then(|| HeaderValue::from_str(&value).ok())
                .flatten()
        } else {
            None
        }
    }
}
impl OriginCookies {
    fn insert(&self, value: &str, url: &Url) {
        // Preserve existing sessions when a server floods distinct cookies.
        // A candidate update commits only within both storage budgets.
        if value.len() > 4096 {
            return;
        }
        let Ok(mut jar) = self.jar.lock() else {
            return;
        };
        let mut candidate = cookie_store::CookieStore::from_cookies(
            jar.iter_unexpired()
                .cloned()
                .map(Ok::<_, std::convert::Infallible>),
            false,
        )
        .expect("infallible cookie iterator");
        if candidate.parse(value, url).is_err() {
            return;
        }
        let count = candidate.iter_any().count();
        let bytes: usize = candidate
            .iter_any()
            .map(|cookie| cookie.to_string().len())
            .sum();
        if count <= 64 && bytes <= 16 * 1024 {
            *jar = candidate;
        }
    }

    fn seed(&self, fields: &mut HeaderMap, root: &Url) {
        if let Ok(mut seeded) = self.seeded.lock()
            && let Ok(mut jar) = self.jar.lock()
        {
            for name in seeded.drain(..) {
                jar.remove(root.host_str().unwrap_or_default(), "/", &name);
            }
        }
        let Some(value) = fields
            .get("cookie")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
        else {
            return;
        };
        if value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .any(|pair| !pair.contains('='))
        {
            return;
        }
        fields.remove("cookie");
        for pair in value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
        {
            self.insert(&format!("{pair}; Path=/"), root);
            if let Some((name, _)) = pair.split_once('=')
                && let Ok(mut seeded) = self.seeded.lock()
            {
                seeded.push(name.trim().to_owned());
            }
        }
    }
}

fn invalid(message: &'static str) -> FetchError {
    FetchError::new(FetchErrorKind::InvalidRequest, message)
}
fn io_error(_: impl std::fmt::Display) -> FetchError {
    FetchError::new(FetchErrorKind::Io, "Playback transport unavailable")
}

impl PlaybackRelay {
    pub fn start(url: &str, headers: &[(String, String)]) -> Result<Self, FetchError> {
        Self::start_with_policy(url, headers, PlaybackPolicy::default())
    }

    pub fn start_with_policy(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
    ) -> Result<Self, FetchError> {
        Self::start_inner(url, headers, policy, None, None, false, false)
    }

    /// Starts a relay for an explicitly live stream. Unbounded 2xx media bodies
    /// get a longer idle-progress downstream write timeout so bursty live
    /// caches and prefetched spares are not cut off after 15 s; headers,
    /// manifests, finite bodies, and non-2xx responses keep the strict 15 s
    /// total write deadline.
    pub fn start_live_with_policy(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
    ) -> Result<Self, FetchError> {
        Self::start_inner(url, headers, policy, None, None, false, true)
    }

    /// Media3 may need to reopen an extensionless source as DASH after its
    /// progressive extractor sees the MPD. Retain the initial body briefly.
    pub fn start_media3(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
    ) -> Result<Self, FetchError> {
        Self::start_inner(url, headers, policy, None, None, true, false)
    }

    pub fn start_external(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
    ) -> Result<(Self, ExternalAdmission), FetchError> {
        Self::start_gated(url, headers, policy, None)
    }

    /// Serves opaque media routes on the interface of an established Cast connection.
    /// Only the selected receiver is admitted. The caller grants upstream access
    /// after the receiver's authenticated media request and policy revalidation.
    pub fn start_cast(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        listen: SocketAddr,
        receiver: IpAddr,
        format: CastRelayFormat,
    ) -> Result<(Self, ExternalAdmission), FetchError> {
        if listen.ip().is_unspecified()
            || listen.ip().is_multicast()
            || receiver.is_unspecified()
            || receiver.is_multicast()
            || listen.is_ipv4() != receiver.is_ipv4()
        {
            return Err(invalid("Invalid Cast interface"));
        }
        Self::start_gated(
            url,
            headers,
            policy,
            Some(ExternalNetwork {
                listen,
                peer: Some(receiver),
                format,
            }),
        )
    }

    /// Apple's public route picker does not expose the selected receiver's IP.
    /// This LAN listener admits only private IPv4 peers bearing its random
    /// capability. Provider URLs and headers remain behind opaque HLS routes.
    /// The runtime must retire local playback and grant the admission gate
    /// before any provider request can start, including AVPlayer's priming fetch.
    pub fn start_airplay(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        listen: SocketAddr,
    ) -> Result<(Self, ExternalAdmission), FetchError> {
        if !matches!(listen.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_link_local()) {
            return Err(invalid("AirPlay requires a private LAN interface"));
        }
        Self::start_gated(
            url,
            headers,
            policy,
            Some(ExternalNetwork {
                listen,
                peer: None,
                format: CastRelayFormat::Hls,
            }),
        )
    }

    /// Capability-bearing GET and HEAD requests from the selected receiver.
    pub fn cast_requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    fn start_gated(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        cast: Option<ExternalNetwork>,
    ) -> Result<(Self, ExternalAdmission), FetchError> {
        let (state, _) = watch::channel(ExternalState::Waiting);
        let requested = Arc::new(AtomicBool::new(false));
        let gate = ExternalGate(state.clone(), requested.clone());
        let relay = Self::start_inner(url, headers, policy, Some(gate), cast, false, false)?;
        Ok((relay, ExternalAdmission(state, requested)))
    }

    fn start_inner(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        external_gate: Option<ExternalGate>,
        cast: Option<ExternalNetwork>,
        media3: bool,
        live: bool,
    ) -> Result<Self, FetchError> {
        #[cfg(feature = "vpn")]
        let policy = {
            let mut value = policy;
            value.tunnel = crate::tunnel::gateway::select(value.tunnel)?;
            value
        };
        let mut root = Url::parse(url).map_err(|_| invalid("Invalid playback URL"))?;
        if !matches!(root.scheme(), "http" | "https") {
            return Err(invalid("Playback relay requires HTTP or HTTPS"));
        }
        let fields = Arc::new(Mutex::new(parse_headers(headers)?));
        let mut random = [0u8; 24];
        getrandom::fill(&mut random).map_err(io_error)?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        #[cfg(test)]
        let loopback_port = RELAY_PORT.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let loopback_port = 0;
        let listener = TcpListener::bind(cast.map_or_else(
            || SocketAddr::from(([127, 0, 0, 1], loopback_port)),
            |network| network.listen,
        ))
        .map_err(io_error)?;
        listener.set_nonblocking(true).map_err(io_error)?;
        let local = listener.local_addr().map_err(io_error)?;
        let proxy = format!("http://{local}");
        #[cfg(test)]
        let mut memory = crate::test_transport::listens_to(&root).then(|| {
            assert!(
                INLINE_RELAY_RUNTIME.with(std::cell::Cell::get),
                "in-memory HTTP needs an inline relay"
            );
            crate::test_transport::Listener::bind(local.port())
        });
        let path = format!("/{token}/");
        let prefix = format!("{proxy}{path}");
        let cookies = Arc::new(OriginCookies {
            origin: root.origin(),
            jar: Mutex::new(cookie_store::CookieStore::default()),
            seeded: Mutex::new(Vec::new()),
        });
        cookies.seed(&mut *fields.lock().map_err(|_| io_error("lock"))?, &root);
        let builder = || -> Result<reqwest::ClientBuilder, FetchError> {
            Ok(reqwest::Client::builder()
                .tls_backend_preconfigured(crate::tls::client_config(&policy.extra_roots_der)?)
                .redirect(reqwest::redirect::Policy::none())
                .referer(false)
                .cookie_provider(cookies.clone())
                .no_proxy()
                .connect_timeout(Duration::from_secs(8))
                .read_timeout(UPSTREAM_READ_TIMEOUT))
        };
        let local_root = crate::local_relay::capability(root.as_str());
        let upstream = |public_only: bool| {
            let base = builder()?;
            let routed = match &policy.tunnel {
                Some(_) if !public_only && local_root.is_some() => base,
                Some(route) => route.apply(base, public_only)?,
                None if public_only => base.dns_resolver(Arc::new(crate::PublicResolver)),
                None => crate::system_dns(base),
            };
            routed.build().map_err(crate::error::from_reqwest)
        };
        let client = upstream(false)?;
        let public_client = upstream(true)?;
        let request = client
            .get(root.clone())
            .build()
            .map_err(crate::error::from_reqwest)?;
        root = request.url().clone();
        let url_auth = request.headers().get("authorization").cloned();
        if let Some(auth) = &url_auth {
            fields
                .lock()
                .map_err(|_| io_error("lock"))?
                .entry("authorization")
                .or_insert(auth.clone());
        }
        let source_url = url.to_owned();
        let url = if let Some(network) = cast {
            format!("{prefix}{}", network.format.root_path())
        } else if external_gate.is_some() {
            format!("{prefix}stream{}", media_suffix(&root))
        } else {
            map_url(&prefix, &root)?
        };
        let error = Arc::new(Mutex::new(None));
        let dash_root = Arc::new(Mutex::new(DashRoot {
            save_for_retry: media3 && !is_dash_url(&source_url),
            ..DashRoot::default()
        }));
        #[cfg(any(test, feature = "test-support"))]
        let write_timeouts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(any(test, feature = "test-support"))]
        let retired = Arc::new(AtomicBool::new(false));
        #[cfg(any(test, feature = "test-support"))]
        let retired_worker = retired.clone();
        let requests = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let cast_dash = cast.is_some_and(|network| network.format == CastRelayFormat::Dash);
        let session = Arc::new(Session {
            #[cfg(test)]
            memory_manifest_slots: memory.as_ref().map(|_| Semaphore::new(2)),
            requests: requests.clone(),
            lan: cast.is_some(),
            cast_peer: cast.and_then(|network| network.peer),
            prefix,
            proxy: proxy.clone(),
            path,
            root,
            root_requests: AtomicU64::new(0),
            media3,
            live,
            opaque: (!cast_dash && external_gate.is_some())
                .then(|| Mutex::new(OpaqueRoutes::default())),
            dash_cast: cast_dash.then(|| Mutex::new(dash_cast::Routes::default())),
            external_gate,
            headers: fields.clone(),
            client,
            public_client,
            local: local_root,
            policy,
            error: error.clone(),
            dash_root: dash_root.clone(),
            #[cfg(any(test, feature = "test-support"))]
            write_timeouts: write_timeouts.clone(),
        });
        let prefix = session.prefix.clone();
        let (stop, stopped) = oneshot::channel();
        let (cancel_inflight, mut cancel_rx) =
            tokio::sync::mpsc::unbounded_channel::<oneshot::Sender<()>>();
        let (closed_tx, closed) = oneshot::channel();
        let closed_guard = RelayClosed {
            done: Some(closed_tx),
            #[cfg(any(test, feature = "test-support"))]
            retired: retired_worker,
        };
        #[cfg(test)]
        let on_worker_start = ON_WORKER_START.with(std::cell::RefCell::take);
        let registration = local
            .ip()
            .is_loopback()
            .then(|| crate::local_relay::Registration::new(&prefix));
        let relay_future = async move {
            let _registration = registration;
            #[cfg(test)]
            if let Some(start) = on_worker_start {
                start();
            }
            let mut stopped = stopped;
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                return;
            };
            let expires = tokio::time::sleep(Duration::from_secs(45));
            tokio::pin!(expires);
            let mut expiring = session.external_gate.is_some();
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut expires, if expiring => {
                        expiring = false;
                        if let Some(gate) = &session.external_gate {
                            gate.expire_if_unused();
                        }
                    }
                    _ = &mut stopped => break,
                    Some(reply) = cancel_rx.recv() => {
                        tasks.abort_all();
                        while tasks.join_next().await.is_some() {}
                        let _ = reply.send(());
                    }
                    Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
                    connection = async {
                        #[cfg(test)]
                        if let Some(memory) = &mut memory {
                            return memory.accept().await.map(|socket| (RelaySocket::Memory(socket), local));
                        }
                        listener.accept().await.map(|(socket, remote)| (RelaySocket::Tcp(socket), remote))
                    }, if tasks.len() < MAX_CONNECTIONS => {
                        let Ok((socket, remote)) = connection else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                        if session.cast_peer.is_some_and(|peer| peer != remote.ip()) { continue; }
                        if session.lan && session.cast_peer.is_none()
                            && !matches!(remote.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() || ip.is_loopback()) { continue; }
                        let session = session.clone();
                        match socket {
                            RelaySocket::Tcp(socket) => {
                                #[cfg(any(test, feature = "test-support"))]
                                if INLINE_RELAY_RUNTIME.with(|flag| flag.get()) {
                                    let _ = socket.set_nodelay(true);
                                }
                                tasks.spawn(async move { let _ = serve(socket, &session).await; });
                            }
                            #[cfg(test)]
                            RelaySocket::Memory(socket) => {
                                tasks.spawn(async move { let _ = serve(socket, &session).await; });
                            }
                        }
                    }
                }
            }
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        };
        closed_guard.spawn(relay_future)?;
        Ok(Self {
            requests,
            prefix,
            url,
            source_url,
            url_auth,
            cookies,
            stop: Some(stop),
            cancel_inflight,
            closed: Some(closed),
            headers: fields,
            error,
            dash_root,
            #[cfg(any(test, feature = "test-support"))]
            write_timeouts,
            #[cfg(any(test, feature = "test-support"))]
            retired,
            #[cfg(any(test, feature = "test-support"))]
            live,
        })
    }

    /// Returns an observer for this relay's retirement acknowledgement.
    #[cfg(any(test, feature = "test-support"))]
    pub fn retirement(&self) -> RelayRetirement {
        RelayRetirement(self.retired.clone())
    }

    /// Join transport retirement before a caller opens a fallback connection.
    /// Ordinary player drops remain nonblocking; unsupported shared-input probes
    /// use this acknowledgement so they cannot transiently exceed a limit.
    pub async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(closed) = self.closed.take() {
            let _ = closed.await;
        }
    }

    /// A native thread can join retirement without a Tokio executor.
    pub fn shutdown_blocking(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(closed) = self.closed.take() {
            let _ = closed.blocking_recv();
        }
    }

    /// Number of downstream write deadlines reached by this relay owner.
    /// Request parsing and upstream read deadlines do not contribute.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_timeouts(&self) -> usize {
        self.write_timeouts
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether this relay was started with explicit live downstream timeout policy.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_live(&self) -> bool {
        self.live
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Retained by the host to recognize canceled loads after retirement.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// A native player's top-level load must stay inside this capability.
    pub fn owns_url(&self, url: &str) -> bool {
        url.starts_with(&self.prefix)
    }

    pub fn source_url(&self) -> &str {
        &self.source_url
    }

    /// Whether the most recent classified source GET returned a validated MPD.
    pub fn observed_dash(&self) -> bool {
        self.dash_root.lock().is_ok_and(|root| root.observed)
    }

    /// Select DASH for one retry on this relay. The next root GET consumes
    /// the saved MPD if it is still fresh.
    pub fn prepare_dash_retry(&self) -> bool {
        self.dash_root.lock().is_ok_and(|mut root| {
            if let Some(saved) = &mut root.saved {
                saved.armed = true;
            }
            root.observed
        })
    }

    /// A sanitized upstream failure for the native player's existing error UI.
    /// Aborts any in-flight upstream requests (including during `fetch`/`sniff`
    /// before response headers are sent) and awaits their teardown so a new
    /// request cannot overlap a stalled connection under a 1-connection limit.
    pub async fn cancel_inflight(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cancel_inflight.send(tx).is_ok() {
            let _ = rx.await;
        }
    }

    pub fn take_error_code(&self) -> Option<&'static str> {
        self.error.lock().ok()?.take().map(|err| match err {
            RelayError::HttpsDowngrade => "ERROR_CODE_HTTPS_DOWNGRADE",
            RelayError::Fetch(FetchErrorKind::Connect) => "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED",
            RelayError::Fetch(FetchErrorKind::Timeout) => {
                "ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT"
            }
            RelayError::Fetch(FetchErrorKind::Unsupported) => {
                "ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED"
            }
            RelayError::Fetch(_) => "ERROR_CODE_IO_UNSPECIFIED",
        })
    }

    pub fn update_headers(&self, headers: &[(String, String)]) -> Result<(), FetchError> {
        let mut fields = parse_headers(headers)?;
        let root = Url::parse(&self.source_url).map_err(|_| invalid("Invalid playback URL"))?;
        self.cookies.seed(&mut fields, &root);
        if let Some(auth) = &self.url_auth {
            fields.entry("authorization").or_insert(auth.clone());
        }
        let mut headers = self.headers.lock().map_err(|_| io_error("lock"))?;
        if *headers != fields {
            let mut root = self.dash_root.lock().map_err(|_| io_error("lock"))?;
            root.saved = None;
            *headers = fields;
        }
        Ok(())
    }

    #[cfg(feature = "test-support")]
    /// Key requests for relays whose source has this exact origin. Tests must
    /// retain their listening socket so another test cannot reuse its port.
    pub fn key_requests_for(source: &str) -> usize {
        let origin = Url::parse(source)
            .expect("valid synthetic source URL")
            .origin();
        TEST_KEY_REQUESTS
            .lock()
            .expect("test counters")
            .get(&origin)
            .copied()
            .unwrap_or(0)
    }
}

#[cfg(feature = "test-support")]
static TEST_KEY_REQUESTS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<url::Origin, usize>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

impl Drop for PlaybackRelay {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn parse_headers(headers: &[(String, String)]) -> Result<HeaderMap, FetchError> {
    let mut fields = HeaderMap::new();
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("Invalid playback header"))?;
        let value = HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| invalid("Invalid playback header"))?;
        if !matches!(
            name.as_str(),
            "host" | "connection" | "content-length" | "transfer-encoding"
        ) {
            fields.insert(name, value);
        }
    }
    Ok(fields)
}

/// A URL hint for routing a known MPD without probing MPEG-TS. The relay
/// still validates the response body before exposing it as DASH.
pub fn is_dash_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url
                .path()
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mpd"))
    })
}

fn map_url(prefix: &str, url: &Url) -> Result<String, FetchError> {
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(invalid("Unsupported playback subresource scheme"));
    }
    // Preserve paths/extensions/templates for player format detection and DASH
    // substitutions. The capability URL is private and must never be logged.
    let mut url = url.clone();
    url.set_fragment(None);
    Ok(format!("{prefix}{}", url.as_str()))
}

/// Apply only HLS delivery directives. Other client query parameters do not
/// belong to the upstream URL, whose unrelated parameters stay byte-for-byte.
fn apply_hls_directives(url: &mut Url, query: &str) -> Result<(), FetchError> {
    let bad = || invalid("Invalid HLS delivery directives");
    let mut directives = BTreeMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let valid = match name.as_ref() {
            "_HLS_msn" | "_HLS_part" => decimal(&value).is_some(),
            "_HLS_skip" => matches!(value.as_ref(), "YES" | "v2"),
            _ => continue,
        };
        if !valid || directives.insert(name, value).is_some() {
            return Err(bad());
        }
    }
    if directives.is_empty() {
        return Ok(());
    }
    let mut merged = url
        .query()
        .filter(|query| !query.is_empty())
        .into_iter()
        .flat_map(|query| query.split('&'))
        .filter(|pair| {
            url::form_urlencoded::parse(pair.as_bytes())
                .next()
                .is_none_or(|(name, _)| !directives.contains_key(&name))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if directives.contains_key("_HLS_part")
        && !directives.contains_key("_HLS_msn")
        && !merged.iter().any(|pair| {
            url::form_urlencoded::parse(pair.as_bytes())
                .next()
                .is_some_and(|(name, value)| name == "_HLS_msn" && decimal(&value).is_some())
        })
    {
        return Err(bad());
    }
    merged.extend(
        directives
            .into_iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    url.set_query(Some(&merged.join("&")));
    Ok(())
}

impl Session {
    fn manifest_slots(&self) -> &Semaphore {
        // A paused soak must not wait on a permit held by another test's runtime.
        #[cfg(test)]
        if let Some(slots) = &self.memory_manifest_slots {
            return slots;
        }
        static MANIFESTS: OnceLock<Semaphore> = OnceLock::new();
        MANIFESTS.get_or_init(|| Semaphore::new(2))
    }

    fn observe_non_dash_source(&self, request: Option<u64>) -> io::Result<()> {
        if let Some(request) = request {
            self.dash_root
                .lock()
                .map_err(|_| io::Error::other("Playback transport closed"))?
                .observe(request, None);
        }
        Ok(())
    }

    fn cors(&self) -> &'static str {
        if self.lan {
            concat!(
                "Access-Control-Allow-Origin: *\r\n",
                "Access-Control-Allow-Private-Network: true\r\n",
                "Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n",
                "Access-Control-Allow-Headers: Range, If-Range\r\n",
                "Access-Control-Expose-Headers: Content-Range, Accept-Ranges\r\n",
            )
        } else {
            ""
        }
    }
}

enum RelaySocket {
    Tcp(tokio::net::TcpStream),
    #[cfg(test)]
    Memory(tokio::io::DuplexStream),
}

async fn serve(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    session: &Session,
) -> io::Result<()> {
    let request = read_request(&mut socket, session).await?;
    let mut lines = request.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default();
    let head_only = method == "HEAD";
    let path = first.next().unwrap_or_default();
    // `admit` has compared the capability; this only takes it off.
    let path = path.strip_prefix(&session.proxy).unwrap_or(path);
    let Some(target) = path.strip_prefix(&session.path) else {
        return Err(io::Error::other("Invalid local request"));
    };
    let mut opaque_route = None;
    let mut dash_clock = false;
    let (raw_key, target) = if let Some(routes) = &session.dash_cast {
        let (id, _) = target.split_once('?').unwrap_or((target, ""));
        let root = id == CastRelayFormat::Dash.root_path();
        opaque_route = Some((id, root));
        if root {
            (false, session.root.clone())
        } else {
            let resolved = routes.lock().ok().and_then(|mut routes| routes.lookup(id));
            let Some((url, clock)) = resolved else {
                return answer(
                    session,
                    &mut socket,
                    head_only,
                    404,
                    b"Unknown playback link",
                )
                .await;
            };
            dash_clock = clock;
            (false, url)
        }
    } else if let Some(routes) = &session.opaque {
        let (id, query) = target.split_once('?').unwrap_or((target, ""));
        let suffix = if session.lan {
            ".m3u8"
        } else {
            media_suffix(&session.root)
        };
        let root = id.strip_prefix("stream") == Some(suffix);
        let resolved = routes.lock().ok().and_then(|routes| {
            if root {
                Some(OpaqueTarget {
                    key: false,
                    url: session.root.clone(),
                    playlist: suffix == ".m3u8" || routes.root_is_playlist,
                })
            } else {
                routes.target(id)
            }
        });
        let Some(mut resolved) = resolved else {
            return answer(
                session,
                &mut socket,
                head_only,
                404,
                b"Unknown playback link",
            )
            .await;
        };
        if resolved.playlist && apply_hls_directives(&mut resolved.url, query).is_err() {
            return answer(
                session,
                &mut socket,
                head_only,
                400,
                b"Invalid HLS delivery directives",
            )
            .await;
        }
        opaque_route = Some((id, root));
        (resolved.key, resolved.url)
    } else {
        let target = if let Some(url) = target.strip_prefix("dash-clock/") {
            dash_clock = true;
            url
        } else {
            target
        };
        let (is_key, url) = target
            .strip_prefix("key/")
            .map_or((false, target), |url| (true, url));
        let Ok(url) = Url::parse(url) else {
            return answer(session, &mut socket, head_only, 400, b"Invalid target").await;
        };
        (is_key, url)
    };
    if dash_clock && !(method == "GET" || session.lan && method == "OPTIONS") {
        return answer(session, &mut socket, head_only, 404, b"Unknown DASH clock").await;
    }
    if dash_clock
        && session.dash_cast.is_none()
        && !session
            .dash_root
            .lock()
            .is_ok_and(|root| root.clocks.contains(&target))
    {
        return answer(session, &mut socket, head_only, 404, b"Unknown DASH clock").await;
    }
    #[cfg(feature = "test-support")]
    if raw_key {
        *TEST_KEY_REQUESTS
            .lock()
            .expect("test counters")
            .entry(session.root.origin())
            .or_default() += 1;
    }
    if session.lan {
        if method == "OPTIONS" {
            let response = format!(
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n{}\r\n",
                session.cors()
            );
            return send_bytes(session, &mut socket, response.as_bytes()).await;
        }
        session.requests.fetch_add(1, Ordering::Relaxed);
    }
    if !matches!(method, "GET" | "HEAD") || !matches!(target.scheme(), "http" | "https") {
        return answer(session, &mut socket, head_only, 400, b"Unsupported request").await;
    }
    if session.root.scheme() == "https" && target.scheme() == "http" {
        if !session.policy.allow_https_downgrade {
            if let Ok(mut error) = session.error.lock() {
                *error = Some(RelayError::HttpsDowngrade);
            }
            return answer(
                session,
                &mut socket,
                head_only,
                502,
                b"Unencrypted playback downgrade refused",
            )
            .await;
        }
        log::warn!(
            "iptv relay {}: following HTTPS-to-HTTP subresource request",
            relay_port(session),
        );
    }
    if let Some(gate) = &session.external_gate
        && !gate.admit().await
    {
        return answer(
            session,
            &mut socket,
            head_only,
            403,
            b"Playback was not started",
        )
        .await;
    }
    let mut headers = session
        .headers
        .lock()
        .map_err(|_| io::Error::other("Transport unavailable"))?
        .clone();
    if target.origin() != session.root.origin() {
        cross_origin::restrict(&mut headers, &session.root, &target);
    }
    // Only range negotiation comes from the local player; no client can inject
    // replacement identity, Host, proxy or hop-by-hop headers.
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && matches!(name.to_ascii_lowercase().as_str(), "range" | "if-range")
            && let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value.trim()),
            )
        {
            headers.insert(name, value);
        }
    }
    let source_request = target == session.root;
    if source_request && !head_only {
        let retried = session
            .dash_root
            .lock()
            .ok()
            .and_then(|mut root| root.take_retry());
        if let Some(body) = retried {
            return send_manifest(session, &mut socket, false, "application/dash+xml", &body).await;
        }
    }
    let cast_root = session.lan && opaque_route.is_some_and(|(_, root)| root);
    if cast_root || dash_clock {
        headers.remove("range");
        headers.remove("if-range");
    }
    let track_source = source_request && !head_only && session.external_gate.is_none();
    let root_request = if track_source || cast_root && !head_only {
        session.root_requests.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        0
    };
    let source_observation = track_source.then_some(root_request);
    let prepared = Prepared {
        same_origin_only: false,
        public_only: session.policy.public_only || target.origin() != session.root.origin(),
        allow_https_downgrade: session.policy.allow_https_downgrade,
        #[cfg(debug_assertions)]
        allow_private_fixture: session.policy.allow_private_fixture,
        // HEAD describes the rewritten entity too, so inspect the same GET
        // response and suppress its body only after representation selection.
        method: reqwest::Method::GET,
        url: target,
        headers,
        body: None,
    };
    let mut prepared = prepared;
    let Some(mut response) = fetch(session, &prepared).await else {
        return answer(
            session,
            &mut socket,
            head_only,
            502,
            b"Playback request failed",
        )
        .await;
    };
    let body_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    if dash_clock && response.status().is_success() {
        return serve_dash_clock(session, &mut socket, response, body_deadline).await;
    }
    let mut upstream_length = content_length(&response);
    // HLS key URIs are opaque bytes, even when a valid key is all printable.
    // This context is minted only while rewriting an EXT-X-KEY attribute.
    if session.external_gate.is_some() && !response.status().is_success() {
        return external_failure(session, &mut socket, &response, head_only).await;
    }
    if raw_key || !response.status().is_success() {
        return stream_response(
            session,
            &mut socket,
            response,
            &[],
            upstream_length,
            head_only,
            false,
        )
        .await;
    }
    let mut first = sniff(session, &mut response, body_deadline).await?;
    let mut kind = classify(&first);
    if kind != Manifest::Binary && response.status() == 206 {
        // Rewriting changes byte offsets and length. Fetch the whole manifest
        // and answer 200 rather than forwarding stale upstream range metadata.
        let nonzero_range =
            prepared.headers.contains_key("range") && is_nonzero_slice(response.headers());
        prepared.headers.remove("range");
        prepared.headers.remove("if-range");
        let Some(mut full) = fetch(session, &prepared).await else {
            return answer(
                session,
                &mut socket,
                head_only,
                502,
                b"Playback request failed",
            )
            .await;
        };
        let full_length = content_length(&full);
        let full_first = if full.status().is_success() {
            sniff(session, &mut full, body_deadline).await?
        } else {
            Vec::new()
        };
        if nonzero_range
            && kind == Manifest::Unsupported
            && classify(&full_first) == Manifest::Binary
            && full.status() == reqwest::StatusCode::OK
        {
            // An ASCII slice of a binary container is not a manifest. Inspect
            // only its full-entity prefix, then retain the requested range.
            session.observe_non_dash_source(source_observation)?;
            return stream_response(
                session,
                &mut socket,
                response,
                &first,
                upstream_length,
                head_only,
                false,
            )
            .await;
        }
        response = full;
        upstream_length = full_length;
        if session.external_gate.is_some() && !response.status().is_success() {
            return external_failure(session, &mut socket, &response, head_only).await;
        }
        if !response.status().is_success() {
            return stream_response(
                session,
                &mut socket,
                response,
                &[],
                upstream_length,
                head_only,
                false,
            )
            .await;
        }
        if response.status() == 206 {
            return answer(
                session,
                &mut socket,
                head_only,
                502,
                b"Partial manifest refused",
            )
            .await;
        }
        first = full_first;
        kind = classify(&first);
    }
    let hls = kind == Manifest::Hls;
    let dash = kind == Manifest::Xml;
    let final_url = response.url().clone();
    let wrong_cast_format = if session.dash_cast.is_some() {
        if cast_root {
            !dash
        } else {
            kind != Manifest::Binary
        }
    } else {
        cast_root && !hls
    };
    if kind == Manifest::Unsupported || wrong_cast_format {
        if cast_root
            && !head_only
            && let Some(routes) = &session.dash_cast
            && !routes
                .lock()
                .map_err(|_| io::Error::other("Transport unavailable"))?
                .reject_root(root_request)
        {
            return answer(
                session,
                &mut socket,
                head_only,
                503,
                b"Superseded manifest request",
            )
            .await;
        }
        session.observe_non_dash_source(source_observation)?;
        if let Ok(mut error) = session.error.lock() {
            *error = Some(RelayError::Fetch(FetchErrorKind::Unsupported));
        }
        return answer(
            session,
            &mut socket,
            head_only,
            415,
            b"Unsupported playlist format",
        )
        .await;
    }
    if hls || dash {
        // Across all player surfaces, at most two manifests are buffered or
        // being sent. Slow consumers cannot multiply the per-manifest budget.
        let _permit = tokio::time::timeout_at(body_deadline, session.manifest_slots().acquire())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Manifest deadline"))?
            .map_err(|_| io::Error::other("Playback transport closed"))?;
        let collected = tokio::time::timeout_at(body_deadline, async {
            let mut body = first.to_vec();
            if body.len() > MAX_MANIFEST {
                return Err(io::Error::other("Manifest exceeds limit"));
            }
            while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
                if body.len().saturating_add(chunk.len()) > MAX_MANIFEST {
                    return Err(io::Error::other("Manifest exceeds limit"));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        })
        .await;
        let body = match collected {
            Ok(Ok(body)) => body,
            Ok(Err(_)) => {
                return answer(
                    session,
                    &mut socket,
                    head_only,
                    502,
                    b"Manifest exceeds limit",
                )
                .await;
            }
            Err(_) => {
                return answer(
                    session,
                    &mut socket,
                    head_only,
                    504,
                    b"Manifest took too long",
                )
                .await;
            }
        };
        let rewritten = if hls {
            let hls_body = body.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&body);
            if let (Some(routes), Some((route, root))) = (&session.opaque, opaque_route) {
                let hash = routes
                    .lock()
                    .map_err(|_| io::Error::other("Transport unavailable"))?
                    .hash
                    .clone();
                let mut batch = RouteBatch::new(hash, route);
                let rewritten =
                    hls::rewrite_with(hls_body, Some(&final_url), |value, key, playlist| {
                        let url = resolve_target(&final_url, value)?;
                        let id = batch.add(key, url, playlist)?;
                        Ok(format!("{}{id}", session.prefix))
                    });
                rewritten.and_then(|body| {
                    let window = hls::media_window(hls_body);
                    let mut routes = routes.lock().map_err(|_| io_error("lock"))?;
                    routes.publish(batch, window)?;
                    routes.note_playlist(route, root);
                    Ok(body)
                })
            } else {
                rewrite_hls(hls_body, &final_url, &session.prefix)
            }
        } else if let Some(routes) = &session.dash_cast {
            let result = {
                let mut routes = routes
                    .lock()
                    .map_err(|_| io::Error::other("Transport unavailable"))?;
                if head_only {
                    Some(routes.preview_root(&body, &final_url, &session.prefix))
                } else {
                    routes.rewrite_root(root_request, &body, &final_url, &session.prefix)
                }
            };
            let Some(result) = result else {
                return answer(
                    session,
                    &mut socket,
                    head_only,
                    503,
                    b"Superseded manifest request",
                )
                .await;
            };
            result
        } else if session.opaque.is_some() {
            Err(invalid("DASH is unavailable in external players"))
        } else {
            rewrite_dash(&body, &final_url, &session.prefix).and_then(|dash| {
                // Without UTCTiming Media3 starts its own SNTP client, outside
                // the authorized HTTP transport.
                if session.media3 && dash.dynamic_without_clock {
                    return Err(invalid("Live DASH requires a supported UTC clock"));
                }
                if !head_only {
                    let mut root = session.dash_root.lock().map_err(|_| io_error("lock"))?;
                    if let Some(request) = source_observation {
                        root.observe(request, Some((&dash.body, dash.clocks)));
                    } else {
                        root.clocks = dash.clocks;
                    }
                }
                Ok(dash.body)
            })
        };
        let Ok(body) = rewritten else {
            session.observe_non_dash_source(source_observation)?;
            if let Ok(mut error) = session.error.lock() {
                *error = Some(RelayError::Fetch(FetchErrorKind::Unsupported));
            }
            return answer(
                session,
                &mut socket,
                head_only,
                502,
                b"Unsupported manifest",
            )
            .await;
        };
        let mime = if hls {
            session.observe_non_dash_source(source_observation)?;
            "application/vnd.apple.mpegurl"
        } else {
            "application/dash+xml"
        };
        send_manifest(session, &mut socket, head_only, mime, &body).await?;
    } else {
        session.observe_non_dash_source(source_observation)?;
        return stream_response(
            session,
            &mut socket,
            response,
            &first,
            upstream_length,
            head_only,
            true,
        )
        .await;
    }
    socket.shutdown().await
}

async fn fetch(session: &Session, prepared: &Prepared) -> Option<reqwest::Response> {
    #[cfg(test)]
    if let Some(response) = crate::test_transport::get(&prepared.url, UPSTREAM_READ_TIMEOUT).await {
        return response.ok();
    }
    #[cfg(feature = "vpn")]
    crate::tunnel::gateway::ensure_current(&session.policy.tunnel).ok()?;
    // Check every adaptive resource. A local root cannot authorize a
    // different origin, another capability or a redirect to the network.
    if let Some(prefix) = &session.local
        && (prepared.public_only
            || crate::local_relay::capability(prepared.url.as_str()).as_ref() != Some(prefix))
    {
        return None;
    }
    match redirect::execute(
        &session.client,
        &session.public_client,
        prepared.clone(),
        if session.local.is_some() { 0 } else { 10 },
        None,
        "playback",
        #[cfg(feature = "vpn")]
        &session.policy.tunnel,
    )
    .await
    {
        Ok(response) => {
            // A completed retry or actual HTTP response supersedes an old
            // transport failure; do not hide a later 403 behind a stale error.
            if let Ok(mut error) = session.error.lock() {
                *error = None;
            }
            Some(response)
        }
        Err(failure) => {
            let relay_error = match failure {
                redirect::ExecuteError::HttpsDowngrade(_) => {
                    log::info!(
                        "iptv relay {}: provider redirected HTTPS stream to HTTP (blocked by policy)",
                        relay_port(session),
                    );
                    RelayError::HttpsDowngrade
                }
                redirect::ExecuteError::Other(err) => {
                    log::info!(
                        "iptv relay {}: a provider request failed: {:?}",
                        relay_port(session),
                        err.kind
                    );
                    RelayError::Fetch(err.kind)
                }
            };
            if let Ok(mut error) = session.error.lock() {
                *error = Some(relay_error);
            }
            None
        }
    }
}

fn content_length(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .or_else(|| response.content_length())
}

fn response_head(response: &reqwest::Response) -> String {
    let mut head = format!(
        "HTTP/1.1 {} Playback\r\nConnection: close\r\n",
        response.status().as_u16()
    );
    for name in [
        "content-type",
        "content-range",
        "accept-ranges",
        "retry-after",
    ] {
        if let Some(value) = response.headers().get(name).and_then(|v| v.to_str().ok()) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head
}

async fn stream_response(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    mut response: reqwest::Response,
    first: &[u8],
    length: Option<u64>,
    head_only: bool,
    live_media: bool,
) -> io::Result<()> {
    let mut head = response_head(&response);
    head.push_str(session.cors());
    if let Some(length) = length {
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    head.push_str("\r\n");
    send_bytes(session, socket, head.as_bytes()).await?;
    if head_only {
        return socket.shutdown().await;
    }
    let started = Instant::now();
    let status = response.status().as_u16();
    let live_body_timeout = session.live
        && live_media
        && response.status() == reqwest::StatusCode::OK
        && length.is_none();
    let mut sent = 0u64;
    let outcome = async {
        send_body_bytes(session, socket, first, live_body_timeout)
            .await
            .map_err(Ended::Player)?;
        sent += first.len() as u64;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    send_body_bytes(session, socket, &chunk, live_body_timeout)
                        .await
                        .map_err(Ended::Player)?;
                    sent += chunk.len() as u64;
                }
                Ok(None) => return Ok(()),
                Err(error) => return Err(Ended::Provider(error)),
            }
        }
    }
    .await;
    log_response_end(
        session,
        status,
        length,
        live_body_timeout,
        started.elapsed(),
        sent,
        &outcome,
    );
    match outcome {
        Ok(()) => socket.shutdown().await,
        Err(Ended::Player(error)) => Err(error),
        Err(Ended::Provider(error)) => Err(io::Error::other(error)),
    }
}

/// Why a relayed response stopped before its provider finished it.
enum Ended {
    /// Writing to the player failed or timed out.
    Player(io::Error),
    /// Reading the provider's body failed.
    Provider(reqwest::Error),
}

/// A relayed response that ran this long is a live stream rather than a
/// segment or playlist, and its end interrupts playback.
const LIVE_RESPONSE: Duration = Duration::from_secs(10);

/// Records why a relayed response ended. Short responses (HLS segments,
/// playlists, a seek's range request) log at debug; live streams, provider
/// failures and error statuses at info, so the diagnostic log shows what
/// interrupted playback. Never logs addresses.
fn log_response_end(
    session: &Session,
    status: u16,
    length: Option<u64>,
    live_body_timeout: bool,
    elapsed: Duration,
    sent: u64,
    outcome: &Result<(), Ended>,
) {
    let why = match outcome {
        Ok(()) if length.is_some() => "the provider finished its stated length",
        Ok(()) => "the provider ended the response",
        Err(Ended::Provider(error)) if error.is_timeout() => "the provider sent nothing for 15 s",
        Err(Ended::Provider(_)) => "the provider connection failed",
        Err(Ended::Player(error)) if error.kind() == io::ErrorKind::TimedOut => {
            if live_body_timeout {
                "the player stopped reading for 60 s"
            } else {
                "the player stopped reading for 15 s"
            }
        }
        Err(Ended::Player(_)) => "the player closed its connection",
    };
    // A provider failure or error status always shows. A player hanging up
    // on a short response (a seek, a zap) is as routine as a completed one.
    let routine = elapsed < LIVE_RESPONSE
        && (200..300).contains(&status)
        && !matches!(outcome, Err(Ended::Provider(_)));
    let level = if routine {
        log::Level::Debug
    } else {
        log::Level::Info
    };
    log::log!(
        level,
        "iptv relay {}: response {status} ended after {:.1} s and {} KiB: {why}",
        relay_port(session),
        elapsed.as_secs_f64(),
        sent / 1024,
    );
}

/// The relay's local port: tells relays apart in a log without naming the
/// provider or the capability.
fn relay_port(session: &Session) -> &str {
    session.proxy.rsplit(':').next().unwrap_or_default()
}

async fn send_manifest(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    head_only: bool,
    mime: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\n{}Content-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
        session.cors(),
        body.len()
    );
    send_bytes(session, socket, head.as_bytes()).await?;
    if !head_only {
        send_bytes(session, socket, body).await?;
    }
    Ok(())
}

async fn serve_dash_clock(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    mut response: reqwest::Response,
    deadline: Instant,
) -> io::Result<()> {
    let timestamp = tokio::time::timeout_at(deadline, async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > 128 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = std::str::from_utf8(&bytes).ok()?.trim();
        chrono::DateTime::parse_from_rfc3339(value).ok()?;
        Some(value.to_owned())
    })
    .await;
    match timestamp {
        Ok(Some(value)) => answer(session, socket, false, 200, value.as_bytes()).await,
        Ok(None) => answer(session, socket, false, 502, b"Invalid DASH clock").await,
        Err(_) => answer(session, socket, false, 504, b"DASH clock took too long").await,
    }
}

async fn sniff(
    session: &Session,
    response: &mut reqwest::Response,
    deadline: tokio::time::Instant,
) -> io::Result<Vec<u8>> {
    let result = sniff_until(response, deadline).await;
    if result
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::TimedOut)
        && let Ok(mut error) = session.error.lock()
    {
        *error = Some(RelayError::Fetch(FetchErrorKind::Timeout));
    }
    result
}

async fn sniff_until(
    response: &mut reqwest::Response,
    deadline: tokio::time::Instant,
) -> io::Result<Vec<u8>> {
    tokio::time::timeout_at(deadline, async {
        let mut first = Vec::new();
        while first.len() < 64 {
            match response.chunk().await.map_err(io::Error::other)? {
                Some(chunk) => first.extend_from_slice(&chunk),
                None => break,
            }
        }
        Ok(first)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Manifest prefix deadline"))?
}

#[derive(PartialEq)]
enum Manifest {
    Hls,
    Xml,
    Binary,
    Unsupported,
}

fn classify(first: &[u8]) -> Manifest {
    let probe = first.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(first);
    let text = String::from_utf8_lossy(probe);
    let text = text.trim_start();
    if text.starts_with("#EXTM3U") {
        return Manifest::Hls;
    }
    let printable = probe
        .iter()
        .all(|byte| *byte >= 0x20 || byte.is_ascii_whitespace());
    if text.starts_with('<') {
        return Manifest::Xml;
    }
    let other_encoding = probe.starts_with(&[0xff, 0xfe])
        || probe.starts_with(&[0xfe, 0xff])
        || probe.starts_with(&[0, b'<'])
        || probe.starts_with(&[b'<', 0])
        || probe.starts_with(&[0, 0, 0, b'<']);
    let unknown_text = !text.starts_with("WEBVTT") && !text.is_empty() && printable;
    if other_encoding || unknown_text {
        Manifest::Unsupported
    } else {
        Manifest::Binary
    }
}

async fn send_bytes(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    let result = tokio::time::timeout(DOWNSTREAM_WRITE_TIMEOUT, socket.write_all(bytes)).await;
    #[cfg(any(test, feature = "test-support"))]
    if result.is_err() {
        session
            .write_timeouts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = session;
    result?
}

async fn send_body_bytes(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    bytes: &[u8],
    live_body_timeout: bool,
) -> io::Result<()> {
    if live_body_timeout {
        send_bytes_with_idle_timeout(session, socket, bytes, LIVE_DOWNSTREAM_WRITE_TIMEOUT).await
    } else {
        send_bytes(session, socket, bytes).await
    }
}

async fn send_bytes_with_idle_timeout(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    mut bytes: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    while !bytes.is_empty() {
        match tokio::time::timeout(timeout, socket.write(bytes)).await {
            Ok(Ok(0)) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(Ok(written)) => bytes = &bytes[written..],
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                #[cfg(any(test, feature = "test-support"))]
                session
                    .write_timeouts
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                #[cfg(not(any(test, feature = "test-support")))]
                let _ = session;
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
        }
    }
    Ok(())
}

/// What the bytes received so far say about a connection.
#[derive(Debug, PartialEq)]
enum Admission {
    /// A request for this relay's capability.
    Admitted,
    /// Too few bytes to tell.
    Undecided,
    /// These bytes cannot become such a request.
    Refused,
}

/// `bytes` after `literal`; `Err(true)` when `bytes` is still a beginning
/// of `literal`, `Err(false)` when it differs.
fn after<'a>(bytes: &'a [u8], literal: &[u8]) -> Result<&'a [u8], bool> {
    match bytes.strip_prefix(literal) {
        Some(rest) => Ok(rest),
        None => Err(literal.starts_with(bytes)),
    }
}

/// Whether `a` equals `b`, in a time that depends on their length alone.
fn same(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    bool::from(a.ct_eq(b))
}

/// Whether `head`, the first bytes of a connection, begins a request for
/// the capability: `GET` or `HEAD`, then the capability path `capability`
/// (`/<token>/`), alone or behind this relay's own address `proxy`
/// (`http://127.0.0.1:<port>`: a player using it as its proxy).
///
/// Nothing but the capability is secret, so everything before it is
/// compared as it arrives and a connection that starts otherwise (another
/// method, another host, a TLS handshake) is refused at once. The
/// capability is compared in one piece once all of it is there and in
/// constant time: neither a partial token nor the time of a refusal says
/// how much of a guess was right.
fn admit(head: &[u8], proxy: &str, capability: &str, cast: bool) -> Admission {
    let target = match (after(head, b"GET "), after(head, b"HEAD ")) {
        (Ok(target), _) | (_, Ok(target)) => target,
        (Err(true), _) | (_, Err(true)) => return Admission::Undecided,
        _ if cast => match after(head, b"OPTIONS ") {
            Ok(target) => target,
            Err(true) => return Admission::Undecided,
            Err(false) => return Admission::Refused,
        },
        _ => return Admission::Refused,
    };
    let path = if target.first().is_none_or(|byte| *byte == b'/') {
        target
    } else {
        match after(target, proxy.as_bytes()) {
            Ok(path) => path,
            Err(true) => return Admission::Undecided,
            Err(false) => return Admission::Refused,
        }
    };
    // After the address comes a path (`:43210` is another port).
    if path.first().is_some_and(|byte| *byte != b'/') {
        return Admission::Refused;
    }
    let capability = capability.as_bytes();
    match path.get(..capability.len()) {
        Some(shown) if same(shown, capability) => Admission::Admitted,
        Some(_) => Admission::Refused,
        // A request line that ends before the capability could.
        None if path.iter().any(|byte| b" \r\n".contains(byte)) => Admission::Refused,
        None => Admission::Undecided,
    }
}

/// The request head of a connection that asks for the capability
/// (`admit`); an error for every other, which closes it unanswered.
async fn read_request(
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    session: &Session,
) -> io::Result<String> {
    let refused = || io::Error::other("Invalid local request");
    let accepted = tokio::time::Instant::now();
    let mut admitted = false;
    let mut bytes = Vec::new();
    let mut buf = [0; 1024];
    loop {
        if !admitted {
            match admit(&bytes, &session.proxy, &session.path, session.lan) {
                Admission::Admitted => admitted = true,
                Admission::Undecided => {}
                Admission::Refused => return Err(refused()),
            }
        }
        if admitted && bytes.windows(4).any(|v| v == b"\r\n\r\n") {
            break;
        }
        let allowed = if admitted {
            REQUEST_HEAD
        } else {
            UNAUTHENTICATED
        };
        let n = tokio::time::timeout_at(accepted + allowed, socket.read(&mut buf)).await??;
        if n == 0 || bytes.len() + n > MAX_REQUEST {
            return Err(refused());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(bytes).map_err(io::Error::other)
}

async fn answer(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    head_only: bool,
    status: u16,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} Error\r\nConnection: close\r\n{}Content-Length: {}\r\n\r\n",
        session.cors(),
        body.len()
    );
    send_bytes(session, socket, head.as_bytes()).await?;
    if !head_only {
        send_bytes(session, socket, body).await?;
    }
    Ok(())
}

async fn external_failure(
    session: &Session,
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    response: &reqwest::Response,
    head_only: bool,
) -> io::Result<()> {
    if response.status() != reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        return answer(session, socket, head_only, 502, b"Playback request failed").await;
    }
    let body = b"Requested range is not satisfiable";
    let mut head = format!(
        "HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\n{}Content-Length: {}\r\n",
        session.cors(),
        body.len(),
    );
    let mut ranges = response.headers().get_all("content-range").iter();
    if let Some(range) = ranges.next().and_then(unsatisfied_length)
        && ranges.next().is_none()
    {
        head.push_str(&format!("Content-Range: bytes */{range}\r\n"));
    }
    head.push_str("\r\n");
    send_bytes(session, socket, head.as_bytes()).await?;
    if !head_only {
        send_bytes(session, socket, body).await?;
    }
    Ok(())
}

fn unsatisfied_length(value: &HeaderValue) -> Option<u64> {
    let (unit, range) = value.to_str().ok()?.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    decimal(range.strip_prefix("*/")?)
}

fn is_nonzero_slice(headers: &HeaderMap) -> bool {
    let mut ranges = headers.get_all("content-range").iter();
    let Some(range) = ranges.next() else {
        return false;
    };
    ranges.next().is_none() && content_range_start(range).is_some_and(|start| start > 0)
}

fn content_range_start(value: &HeaderValue) -> Option<u64> {
    let (unit, range) = value.to_str().ok()?.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (interval, total) = range.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    let (start, end) = (decimal(start)?, decimal(end)?);
    (start <= end && (total == "*" || decimal(total).is_some_and(|total| end < total)))
        .then_some(start)
}

fn decimal(value: &str) -> Option<u64> {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

fn resolve(prefix: &str, base: &Url, value: &str) -> Result<String, FetchError> {
    map_url(prefix, &resolve_target(base, value)?)
}

fn resolve_target(base: &Url, value: &str) -> Result<Url, FetchError> {
    let mut target = base
        .join(value)
        .map_err(|_| invalid("Invalid manifest URL"))?;
    if base.scheme() == "https" && target.scheme() == "http" {
        return Err(invalid("Unencrypted playback downgrade refused"));
    }
    if !matches!(target.scheme(), "http" | "https") || target.host_str().is_none() {
        return Err(invalid("Unsupported playback subresource scheme"));
    }
    target.set_fragment(None);
    Ok(target)
}

mod hls;
use hls::rewrite_hls;

mod dash;
mod dash_cast;
use dash::rewrite_dash;

/// The manifest rewriters as `fuzz/fuzz_targets/manifests.rs` calls them.
/// Compiled only with the `fuzzing` feature, which the fuzz crate alone
/// enables; not an API.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    use super::Url;

    /// The rewritten playlist, or `None` when `base` is not a URL or the
    /// playlist is refused.
    pub fn rewrite_hls(body: &[u8], base: &str, prefix: &str) -> Option<Vec<u8>> {
        super::rewrite_hls(body, &Url::parse(base).ok()?, prefix).ok()
    }

    /// As [`rewrite_hls`], for a DASH manifest.
    pub fn rewrite_dash(body: &[u8], base: &str, prefix: &str) -> Option<Vec<u8>> {
        super::rewrite_dash(body, &Url::parse(base).ok()?, prefix)
            .ok()
            .map(|dash| dash.body)
    }
}

#[cfg(test)]
mod tests {
    mod airplay;
    use super::*;

    const WORKER_WAIT: Duration = Duration::from_secs(5);

    fn relay_with_worker_setup(setup: impl FnOnce() + Send + 'static) -> PlaybackRelay {
        ON_WORKER_START.with(|start| start.replace(Some(Box::new(setup))));
        PlaybackRelay::start("http://127.0.0.1:1/fixture.ts", &[]).unwrap()
    }

    #[tokio::test]
    async fn shutdown_waits_for_worker_socket_to_close() {
        use std::{
            sync::mpsc,
            task::{Context, Waker},
        };

        // A pooled HTTP connection is owned by a spawned worker task.
        // Hold an equivalent TCP connection open in that task's destructor.
        struct HeldSocket {
            _socket: std::net::TcpStream,
            closing: Option<oneshot::Sender<()>>,
            release: mpsc::Receiver<()>,
        }

        impl Drop for HeldSocket {
            fn drop(&mut self) {
                let _ = self.closing.take().unwrap().send(());
                let _ = self.release.recv();
            }
        }

        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = std::net::TcpStream::connect(upstream.local_addr().unwrap()).unwrap();
        let (mut provider, _) = upstream.accept().await.unwrap();
        let (started, running) = oneshot::channel();
        let (closing, held) = oneshot::channel();
        let (release, gate) = mpsc::channel();
        let relay = relay_with_worker_setup(move || {
            tokio::spawn(async move {
                let _socket = HeldSocket {
                    _socket: socket,
                    closing: Some(closing),
                    release: gate,
                };
                let _ = started.send(());
                std::future::pending::<()>().await;
            });
        });
        tokio::time::timeout(WORKER_WAIT, running)
            .await
            .unwrap()
            .unwrap();

        let mut shutdown = std::pin::pin!(relay.shutdown());
        assert!(
            shutdown
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        tokio::time::timeout(WORKER_WAIT, held)
            .await
            .unwrap()
            .unwrap();
        assert!(
            shutdown
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(
            provider.try_read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        release.send(()).unwrap();
        tokio::time::timeout(WORKER_WAIT, shutdown).await.unwrap();
        assert_eq!(
            tokio::time::timeout(WORKER_WAIT, provider.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn shutdown_does_not_join_a_blocked_lookup() {
        let (started, running) = oneshot::channel();
        let (release, lookup) = std::sync::mpsc::channel::<()>();
        let relay = relay_with_worker_setup(move || {
            // The system resolver also runs getaddrinfo as a blocking task.
            tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = lookup.recv();
            });
        });
        tokio::time::timeout(WORKER_WAIT, running)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(WORKER_WAIT, relay.shutdown())
            .await
            .expect("shutdown must return while the lookup is still held");
        release.send(()).unwrap();
    }

    #[test]
    fn worker_acknowledges_shutdown_after_runtime_creation_fails() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (done, mut closed) = oneshot::channel();
        RelayClosed {
            done: Some(done),
            retired: Arc::default(),
        }
        .run_worker(async move { drop(listener) }, || {
            Err(io::Error::other("injected runtime creation failure"))
        });
        closed.try_recv().unwrap();
        assert!(std::net::TcpStream::connect(address).is_err());
    }

    #[test]
    fn dash_retry_body_and_clock_allowlist_follow_the_newest_source() {
        let mut root = DashRoot {
            save_for_retry: true,
            ..DashRoot::default()
        };
        let latest_clock = Url::parse("https://origin.test/latest-clock").unwrap();
        let earlier_clock = Url::parse("https://origin.test/earlier-clock").unwrap();
        root.observe(2, Some((b"latest manifest", vec![latest_clock.clone()])));
        root.observe(1, Some((b"earlier manifest", vec![earlier_clock])));
        assert_eq!(root.saved.as_ref().unwrap().body, b"latest manifest");
        assert_eq!(root.clocks.as_slice(), std::slice::from_ref(&latest_clock));

        // A DASH Location can authorize a different clock before this retry.
        root.clocks = vec![Url::parse("https://origin.test/reload-clock").unwrap()];
        root.saved.as_mut().unwrap().armed = true;
        assert_eq!(
            root.take_retry().as_deref(),
            Some(b"latest manifest".as_slice())
        );
        assert_eq!(root.clocks.as_slice(), std::slice::from_ref(&latest_clock));

        root.save_for_retry = true;
        root.observe(3, Some((b"latest manifest", vec![latest_clock])));
        let oversized = vec![0; MAX_MANIFEST + 1];
        root.observe(4, Some((&oversized, vec![])));
        assert!(root.observed);
        assert!(root.saved.is_none());
    }

    #[test]
    fn xml_and_legacy_text_cannot_fall_through_as_binary() {
        for bytes in [
            b"<MPD><!--\x7f--></MPD>".as_slice(),
            b"<MPD><!--\xc3",
            b"<?xml encoding=\"ISO-8859-1\"?><MPD>\xe9",
        ] {
            assert!(classify(bytes) == Manifest::Xml);
        }
        assert!(classify(b"[playlist]\nTitle1=Caf\xe9") == Manifest::Unsupported);
    }

    #[test]
    fn header_octets_preserve_unicode_but_reject_line_injection() {
        let fields = parse_headers(&[("X-User-Agent".into(), "Synthetic Cañal".into())]).unwrap();
        assert_eq!(
            fields["x-user-agent"].as_bytes(),
            "Synthetic Cañal".as_bytes()
        );
        assert!(parse_headers(&[("Cookie".into(), "a=1\r\nInjected: yes".into())]).is_err());
    }

    #[test]
    fn secure_manifests_cannot_introduce_cleartext_resources() {
        let base = Url::parse("https://synthetic.example.test/main.m3u8").unwrap();
        for body in [
            "#EXTM3U\nhttp://other.example.test/media.ts\n",
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"http://other.example.test/key\"\n",
        ] {
            assert!(rewrite_hls(body.as_bytes(), &base, "http://127.0.0.1:1/cap/").is_err());
        }
        assert!(
            rewrite_dash(
                br#"<MPD><BaseURL>http://other.example.test/</BaseURL></MPD>"#,
                &base,
                "http://127.0.0.1:1/cap/"
            )
            .is_err()
        );
    }
    const PROXY: &str = "http://127.0.0.1:4321";
    const CAPABILITY: &str = "/0123456789abcdef0123456789abcdef0123456789abcdef/";

    fn admitted(head: &str) -> Admission {
        admit(head.as_bytes(), PROXY, CAPABILITY, false)
    }

    #[test]
    fn only_a_request_for_the_capability_is_admitted() {
        for method in ["GET", "HEAD"] {
            // As a player asks, and as one that uses the relay as its proxy.
            for target in [CAPABILITY.to_owned(), format!("{PROXY}{CAPABILITY}")] {
                let line = format!("{method} {target}http://media.example.test/a.ts HTTP/1.1\r\n");
                assert_eq!(admitted(&line), Admission::Admitted, "{line}");
                // Decided with the capability's last byte, not before.
                let shown = format!("{method} {target}");
                assert_eq!(admitted(&shown), Admission::Admitted);
                for cut in 0..shown.len() {
                    assert_eq!(admitted(&shown[..cut]), Admission::Undecided, "{cut}");
                }
            }
        }
    }

    #[test]
    fn first_bytes_that_cannot_ask_for_the_capability_are_refused_at_once() {
        for head in [
            // Another method, a proxy tunnel, a TLS handshake, noise.
            "P",
            "POST /",
            "GET\t",
            "get /",
            "CONNECT 192.0.2.7:443 HTTP/1.1\r\n",
            "\u{16}\u{3}\u{1}",
            "\r\n",
            // A proxy request for another host, port or scheme.
            "GET http://192.0.2.7/key.bin HTTP/1.1\r\n",
            "GET http://127.0.0.1:4322/",
            "GET http://127.0.0.1:43210/",
            "GET https://127.0.0.1:4321/",
            "GET h2",
            "GET *",
            // A request line that ends before the capability could.
            "GET / HTTP/1.1\r\n",
            "GET /0123456789abcdef HTTP/1.1\r\n",
            "GET /0123456789abcdef\n",
            "GET http://127.0.0.1:4321/ HTTP/1.1\r\n",
            "GET http://127.0.0.1:4321 HTTP/1.1\r\n",
        ] {
            assert_eq!(admitted(head), Admission::Refused, "{head:?}");
        }
    }

    /// A guess is answered the same whatever part of it is right: nothing
    /// while it is shorter than the capability, a refusal once it is as
    /// long. So the capability cannot be found a character at a time.
    #[test]
    fn a_wrong_capability_is_judged_whole() {
        let right = CAPABILITY.as_bytes();
        // From the token's first character: the slash before it is no secret.
        for position in 1..right.len() {
            let mut guess = right.to_vec();
            guess[position] = if guess[position] == b'f' { b'0' } else { b'f' };
            let mut head = b"GET ".to_vec();
            head.extend_from_slice(&guess);
            assert_eq!(admit(&head, PROXY, CAPABILITY, false), Admission::Refused);
            for cut in 4..head.len() {
                assert_eq!(
                    admit(&head[..cut], PROXY, CAPABILITY, false),
                    Admission::Undecided,
                    "a partial guess wrong at {position} was judged at {cut}"
                );
            }
        }
        assert!(same(b"", b""));
        assert!(same(b"synthetic", b"synthetic"));
        assert!(!same(b"synthetic", b"synthetid"));
        assert!(!same(b"xynthetic", b"synthetic"));
        assert!(!same(b"synthetic", b"synthetic "));
    }

    #[test]
    fn cookie_flood_cannot_grow_the_store_or_replace_existing_session() {
        use reqwest::cookie::CookieStore;
        let url = Url::parse("https://synthetic.example.test/stream").unwrap();
        let cookies = OriginCookies {
            origin: url.origin(),
            jar: Mutex::new(cookie_store::CookieStore::default()),
            seeded: Mutex::new(Vec::new()),
        };
        cookies.insert("session=first; Path=/", &url);
        for n in 0..1000 {
            cookies.insert(&format!("cookie{n}=synthetic; Path=/"), &url);
        }
        assert_eq!(cookies.jar.lock().unwrap().iter_any().count(), 64);
        cookies.insert("session=renewed; Path=/", &url);
        let sent = cookies.cookies(&url).unwrap();
        assert!(sent.to_str().unwrap().contains("session=renewed"));
        assert!(sent.as_bytes().len() <= 16 * 1024);
        cookies.insert(&format!("oversized={}", "x".repeat(5000)), &url);
        assert!(
            !cookies
                .cookies(&url)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("oversized=")
        );
    }

    #[tokio::test]
    async fn external_player_waits_for_admission_and_receives_opaque_hls_links() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = upstream.local_addr().unwrap();
        let url = format!("http://{origin}/provider-secret/live.m3u8?token=generated%2Fvalue");
        let (relay, mut admission) = PlaybackRelay::start_external(
            &url,
            &[("Authorization".into(), "Bearer generated-secret".into())],
            PlaybackPolicy {
                public_only: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!relay.url().contains("provider-secret"));
        let local = format!(
            "{}?_HLS_msn=273&_HLS_part=2&unrelated=discarded",
            relay.url()
        );
        let viewer = tokio::spawn(async move {
            reqwest::get(local)
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        assert!(
            tokio::time::timeout(Duration::from_secs(5), admission.connected())
                .await
                .unwrap()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(70), upstream.accept())
                .await
                .is_err()
        );
        assert!(admission.allow());
        let (mut socket, request) = upstream_request(&upstream).await;
        assert!(request.starts_with(
            "GET /provider-secret/live.m3u8?token=generated%2Fvalue&_HLS_msn=273&_HLS_part=2 HTTP/"
        ));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer generated-secret")
        );
        let hls = concat!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:6\n# generated-secret\n",
            "#EXT-X-DEFINE:NAME=\"dir\",VALUE=\"generated-secret\"\n",
            "#EXT-X-RENDITION-REPORT:URI=\"other?token=generated-secret\",LAST-MSN=273\n",
            "#EXTINF:6,generated-secret\n{$dir}/segment.ts?token=generated-secret\n",
        );
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{hls}",
                    hls.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let rewritten = tokio::time::timeout(Duration::from_secs(5), viewer)
            .await
            .unwrap()
            .unwrap();
        let media = rewritten
            .lines()
            .find(|line| line.starts_with(relay.prefix()) && line.ends_with(".ts"))
            .unwrap();
        assert!(!rewritten.contains("generated-secret"));
        assert!(!rewritten.contains("provider-secret"));
        let rendition = rewritten
            .lines()
            .find_map(|line| line.strip_prefix("#EXT-X-RENDITION-REPORT:URI=\""))
            .and_then(|line| line.split_once('"'))
            .unwrap()
            .0;
        let rendition = format!("{rendition}?_HLS_skip=v2");
        let viewer = tokio::spawn(async move { reqwest::get(rendition).await.unwrap().status() });
        let (mut socket, request) = upstream_request(&upstream).await;
        assert!(
            request.starts_with(
                "GET /provider-secret/other?token=generated-secret&_HLS_skip=v2 HTTP/"
            )
        );
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n#EXTM3U\n",
            )
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), viewer)
                .await
                .unwrap()
                .unwrap(),
            reqwest::StatusCode::OK
        );

        let media = format!("{media}?_HLS_msn=899");
        let viewer = tokio::spawn(async move {
            reqwest::Client::new()
                .get(media)
                .header("Range", "bytes=1000-")
                .send()
                .await
                .unwrap()
        });
        let (mut socket, request) = upstream_request(&upstream).await;
        assert!(request.starts_with(
            "GET /provider-secret/generated-secret/segment.ts?token=generated-secret HTTP/"
        ));
        assert!(request.to_ascii_lowercase().contains("range: bytes=1000-"));
        socket
            .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */100\r\nContent-Length: 16\r\nConnection: close\r\n\r\ngenerated-secret")
            .await
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(5), viewer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE
        );
        assert_eq!(response.headers()["content-range"], "bytes */100");
        assert_eq!(
            response.text().await.unwrap(),
            "Requested range is not satisfiable"
        );
    }

    async fn upstream_request(upstream: &tokio::net::TcpListener) -> (TcpStream, String) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut socket, _) = upstream.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(socket.read_buf(&mut request).await.unwrap() > 0);
                assert!(request.len() <= MAX_REQUEST);
            }
            (socket, String::from_utf8(request).unwrap())
        })
        .await
        .expect("the synthetic upstream received the request")
    }

    #[tokio::test]
    async fn external_head_errors_send_the_get_headers_without_a_body() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = upstream.local_addr().unwrap();
        let (relay, mut admission) = PlaybackRelay::start_external(
            &format!("http://{origin}/fixture.m3u8"),
            &[],
            PlaybackPolicy {
                public_only: false,
                ..Default::default()
            },
        )
        .unwrap();

        let invalid = format!("{}?_HLS_msn=invalid", relay.url());
        let head = raw_local_request("HEAD", invalid.clone()).await;
        let get = raw_local_request("GET", invalid).await;
        assert!(head.starts_with("HTTP/1.1 400 "));
        assert_eq!(get, format!("{head}Invalid HLS delivery directives"));

        let head = tokio::spawn(raw_local_request("HEAD", relay.url().into()));
        assert!(
            tokio::time::timeout(Duration::from_secs(5), admission.connected())
                .await
                .unwrap()
        );
        assert!(admission.allow());
        let (mut socket, _) = upstream_request(&upstream).await;
        let failure = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 16\r\nConnection: close\r\n\r\ngenerated-secret";
        socket.write_all(failure).await.unwrap();
        let head = head.await.unwrap();
        assert!(head.starts_with("HTTP/1.1 502 "));

        let get = tokio::spawn(raw_local_request("GET", relay.url().into()));
        let (mut socket, _) = upstream_request(&upstream).await;
        socket.write_all(failure).await.unwrap();
        assert_eq!(get.await.unwrap(), format!("{head}Playback request failed"));
    }

    #[tokio::test]
    async fn cast_preflight_neither_admits_nor_fetches_and_errors_include_cors() {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = format!("http://{}/generated.m3u8", upstream.local_addr().unwrap());
        let (relay, gate) = PlaybackRelay::start_cast(
            &source,
            &[],
            PlaybackPolicy::default(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            IpAddr::from([127, 0, 0, 1]),
            CastRelayFormat::Hls,
        )
        .unwrap();
        let preflight = raw_local_request("OPTIONS", relay.url().into()).await;
        assert!(preflight.starts_with("HTTP/1.1 204"));
        assert!(preflight.contains("Access-Control-Allow-Origin: *"));
        assert!(preflight.contains("Access-Control-Allow-Private-Network: true"));
        assert!(!gate.received_request());
        assert_eq!(relay.cast_requests(), 0);
        drop(gate);
        let refused = raw_local_request("GET", relay.url().into()).await;
        assert!(refused.starts_with("HTTP/1.1 403"));
        assert!(refused.contains("Access-Control-Allow-Origin: *"));
        assert_eq!(relay.cast_requests(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), upstream.accept())
                .await
                .is_err()
        );
        relay.shutdown().await;
    }

    /// The relay's diagnostic line for its next ended response on `relay`, among
    /// the lines logged since `log` started (before the relay did).
    async fn response_end(
        log: &crate::test_log::Window,
        relay: &PlaybackRelay,
        level: log::Level,
    ) -> String {
        let port = relay
            .url()
            .split('/')
            .nth(2)
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap();
        let prefix = format!("iptv relay {port}: response 200 ended after ");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(line) = log.find(level, &prefix) {
                    return line;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the relay logged the ended response")
    }

    #[tokio::test]
    async fn the_log_says_why_a_relayed_stream_ended() {
        let log = crate::test_log::window();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let policy = || PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        // MPEG-TS: sync byte, a media PID, then stuffing.
        let packets: Vec<u8> = (0..64)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xff; 184]].concat())
            .collect();
        let head = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n";

        // The player hangs up while the provider is still sending.
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = upstream.local_addr().unwrap();
        let relay =
            PlaybackRelay::start_with_policy(&format!("http://{origin}/live.ts"), &[], policy())
                .unwrap();
        let local = Url::parse(relay.url())
            .unwrap()
            .socket_addrs(|| None)
            .unwrap()[0];
        let mut player = TcpStream::connect(local).await.unwrap();
        let request = format!("GET {} HTTP/1.1\r\n\r\n", relay.url());
        player.write_all(request.as_bytes()).await.unwrap();
        let (mut provider, _) = upstream_request(&upstream).await;
        provider.write_all(head).await.unwrap();
        provider.write_all(&packets).await.unwrap();
        let mut start = [0u8; 64];
        player.read_exact(&mut start).await.unwrap();
        drop(player);
        let more = packets.clone();
        let sending = tokio::spawn(async move {
            while provider.write_all(&more).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        // A player hanging up within seconds (a seek, a zap) is routine.
        let line = response_end(&log, &relay, log::Level::Debug).await;
        assert!(
            line.ends_with(": the player closed its connection"),
            "{line}"
        );
        sending.abort();

        // A short response the provider completes is routine: debug only.
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = upstream.local_addr().unwrap();
        let relay =
            PlaybackRelay::start_with_policy(&format!("http://{origin}/live.ts"), &[], policy())
                .unwrap();
        let local = Url::parse(relay.url())
            .unwrap()
            .socket_addrs(|| None)
            .unwrap()[0];
        let request = format!("GET {} HTTP/1.1\r\n\r\n", relay.url());
        let reply = tokio::spawn(async move {
            let mut player = TcpStream::connect(local).await.unwrap();
            player.write_all(request.as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            player.read_to_end(&mut reply).await.unwrap();
        });
        let (mut provider, _) = upstream_request(&upstream).await;
        provider.write_all(head).await.unwrap();
        provider.write_all(&packets).await.unwrap();
        drop(provider);
        reply.await.unwrap();
        let line = response_end(&log, &relay, log::Level::Debug).await;
        assert!(
            line.ends_with("and 11 KiB: the provider ended the response"),
            "{line}"
        );
    }

    /// The log names a relay by its local port, and the operating system hands
    /// a port to a later relay once an earlier one has closed it. The earlier
    /// relay's line must not be taken for the later relay's own.
    #[tokio::test]
    async fn a_relay_on_a_reused_port_reads_only_its_own_ended_response() {
        crate::test_log::install();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let policy = || PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        // An earlier relay, which logged the end of a response and closed.
        let earlier =
            PlaybackRelay::start_with_policy("http://127.0.0.1:9/old.ts", &[], policy()).unwrap();
        let port = earlier
            .url()
            .split('/')
            .nth(2)
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        earlier.shutdown().await;
        log::debug!(
            "iptv relay {port}: response 200 ended after 14.0 s and 18 KiB: the provider finished its stated length"
        );

        // A later relay on the same port, in a test that took its window
        // before starting the relay.
        let log = crate::test_log::window();
        let _same_port = use_relay_port(port);
        let packets: Vec<u8> = (0..64)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xff; 184]].concat())
            .collect();
        let head = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n";
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = upstream.local_addr().unwrap();
        let relay =
            PlaybackRelay::start_with_policy(&format!("http://{origin}/live.ts"), &[], policy())
                .unwrap();
        assert!(
            relay.url().contains(&format!(":{port}/")),
            "{}",
            relay.url()
        );
        let local = Url::parse(relay.url())
            .unwrap()
            .socket_addrs(|| None)
            .unwrap()[0];
        let request = format!("GET {} HTTP/1.1\r\n\r\n", relay.url());
        let reply = tokio::spawn(async move {
            let mut player = TcpStream::connect(local).await.unwrap();
            player.write_all(request.as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            player.read_to_end(&mut reply).await.unwrap();
        });
        let (mut provider, _) = upstream_request(&upstream).await;
        provider.write_all(head).await.unwrap();
        provider.write_all(&packets).await.unwrap();
        drop(provider);
        reply.await.unwrap();
        let line = response_end(&log, &relay, log::Level::Debug).await;
        assert!(
            line.ends_with("and 11 KiB: the provider ended the response"),
            "{line}"
        );
        relay.shutdown().await;
    }

    async fn raw_local_request(method: &'static str, target: String) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut socket =
                TcpStream::connect(Url::parse(&target).unwrap().socket_addrs(|| None).unwrap()[0])
                    .await
                    .unwrap();
            let request = format!("{method} {target} HTTP/1.1\r\nConnection: close\r\n\r\n");
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            reply
        })
        .await
        .expect("the local relay answered the request")
    }

    #[tokio::test(start_paused = true)]
    async fn opaque_capacity_preserves_active_renditions_and_reclaims_old_windows() {
        let mut routes = OpaqueRoutes::default();
        let base = Url::parse("https://synthetic.example.test/").unwrap();
        let window = |sequence, full: bool| hls::MediaWindow {
            sequence,
            first_listed_sequence: sequence + u64::from(!full),
            last_sequence: sequence + 10,
            availability: Duration::from_secs(60),
        };
        let mut video = RouteBatch::new(routes.hash.clone(), "video");
        let old = video
            .add(false, base.join("old.ts").unwrap(), false)
            .unwrap();
        routes.publish(video, Some(window(1, true))).unwrap();
        let mut audio = RouteBatch::new(routes.hash.clone(), "audio");
        let audio_route = audio
            .add(false, base.join("old.ts").unwrap(), false)
            .unwrap();
        assert_ne!(audio_route, old);
        routes.publish(audio, Some(window(1, true))).unwrap();

        let new_batch = |hash: RandomState, owner| {
            let mut batch = RouteBatch::new(hash, owner);
            let id = batch
                .add(false, base.join("next.ts").unwrap(), false)
                .unwrap();
            (batch, id)
        };
        let (delta, next) = new_batch(routes.hash.clone(), "video");
        routes.publish(delta, Some(window(2, false))).unwrap();
        let pressure = |hash| {
            let mut batch = RouteBatch::new(hash, "other");
            let ids: Vec<_> = (0..MAX_OPAQUE_ROUTES - 2)
                .map(|number| {
                    batch
                        .add(
                            false,
                            base.join(&format!("new-{number}.ts")).unwrap(),
                            false,
                        )
                        .unwrap()
                })
                .collect();
            (batch, ids)
        };
        tokio::time::advance(Duration::from_secs(60)).await;
        let (full, ids) = pressure(routes.hash.clone());
        assert!(routes.publish(full, None).is_err());
        assert!(routes.target(&old).is_some());
        assert!(routes.target(&audio_route).is_some());
        assert!(routes.target(&next).is_some());
        assert!(routes.target(&ids[0]).is_none());

        let (reload, same_next) = new_batch(routes.hash.clone(), "video");
        assert_eq!(next, same_next);
        routes.publish(reload, Some(window(2, true))).unwrap();
        let (full, _) = pressure(routes.hash.clone());
        assert!(
            routes.publish(full, None).is_err(),
            "old window is still usable"
        );
        assert!(routes.target(&old).is_some());
        tokio::time::advance(Duration::from_secs(60)).await;
        let (full, _) = pressure(routes.hash.clone());
        routes.publish(full, None).unwrap();
        assert!(routes.target(&old).is_none());
        assert!(routes.target(&audio_route).is_some());
        assert!(routes.target(&next).is_some());
        assert!(ids.iter().all(|id| routes.target(id).is_some()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_route_table_recovers_after_the_carried_window_expires() {
        let mut routes = OpaqueRoutes::default();
        let base = Url::parse("https://synthetic.example.test/").unwrap();
        let mut first = RouteBatch::new(routes.hash.clone(), "video");
        let old = first
            .add(false, base.join("old.ts").unwrap(), false)
            .unwrap();
        let retained = first
            .add(false, base.join("retained.ts").unwrap(), false)
            .unwrap();
        let start = hls::MediaWindow {
            sequence: 0,
            first_listed_sequence: 0,
            last_sequence: 2,
            availability: Duration::from_secs(60),
        };
        routes.publish(first, Some(start)).unwrap();

        let mut other = RouteBatch::new(routes.hash.clone(), "audio");
        let other_ids: Vec<_> = (0..MAX_OPAQUE_ROUTES - 2)
            .map(|i| {
                other
                    .add(false, base.join(&format!("audio-{i}.ts")).unwrap(), false)
                    .unwrap()
            })
            .collect();
        routes.publish(other, None).unwrap();

        let hash = routes.hash.clone();
        let make_batch = |include_new: bool| {
            let mut batch = RouteBatch::new(hash.clone(), "video");
            assert_eq!(
                batch
                    .add(false, base.join("retained.ts").unwrap(), false)
                    .unwrap(),
                retained
            );
            let new_route = include_new.then(|| {
                batch
                    .add(false, base.join("next.ts").unwrap(), false)
                    .unwrap()
            });
            (batch, new_route)
        };
        let (delta, _) = make_batch(false);
        let (rollover, next) = make_batch(true);
        let next = next.unwrap();
        routes
            .publish(
                delta,
                Some(hls::MediaWindow {
                    first_listed_sequence: 1,
                    availability: Duration::from_secs(120),
                    ..start
                }),
            )
            .unwrap();
        let advanced = hls::MediaWindow {
            sequence: 1,
            first_listed_sequence: 1,
            last_sequence: 3,
            ..start
        };
        assert!(routes.publish(rollover, Some(advanced)).is_err());
        assert!(routes.target(&old).is_some());
        assert!(routes.target(&next).is_none());

        tokio::time::advance(Duration::from_secs(60)).await;
        let (rollover, _) = make_batch(true);
        assert!(routes.publish(rollover, Some(advanced)).is_err());
        assert!(routes.target(&old).is_some());
        assert!(routes.target(&next).is_none());

        tokio::time::advance(Duration::from_secs(60)).await;
        let (rollover, _) = make_batch(true);
        routes.publish(rollover, Some(advanced)).unwrap();
        assert!(routes.target(&old).is_none());
        assert!(routes.target(&retained).is_some());
        assert!(routes.target(&next).is_some());
        assert!(other_ids.iter().all(|id| routes.target(id).is_some()));
    }

    #[test]
    fn delta_hls_retires_only_routes_older_than_the_whole_window() {
        let prior = RollingRoute {
            owner: Arc::from("video"),
            window: hls::MediaWindow {
                sequence: 10,
                first_listed_sequence: 10,
                last_sequence: 20,
                availability: Duration::from_secs(60),
            },
            expires: None,
        };
        let delta = |sequence| hls::MediaWindow {
            sequence,
            first_listed_sequence: sequence + 5,
            last_sequence: sequence + 10,
            ..prior.window
        };
        assert!(!prior.precedes(delta(11)));
        assert!(!prior.precedes(delta(20)));
        assert!(prior.precedes(delta(21)));
        assert!(!delta(5).carries(prior.window));
        assert!(delta(6).carries(prior.window));
        assert!(delta(20).carries(prior.window));
        assert!(!delta(21).carries(prior.window));
    }

    #[test]
    fn hls_directives_are_validated_and_replace_only_their_own_keys() {
        let base =
            Url::parse("https://synthetic.example.test/live?_HLS_msn=1&tag=a%2Fb+%20&&other=1")
                .unwrap();
        let mut reloaded = base.clone();
        apply_hls_directives(
            &mut reloaded,
            "_HLS_msn=11&_HLS_skip=YES&unrelated=discarded",
        )
        .unwrap();
        assert_eq!(
            reloaded.query(),
            Some("tag=a%2Fb+%20&&other=1&_HLS_msn=11&_HLS_skip=YES")
        );
        for invalid in [
            "_HLS_msn=x",
            "_HLS_part=-1",
            "_HLS_skip=NO",
            "_HLS_msn=0&_HLS_msn=1",
            "_HLS_msn=18446744073709551616",
        ] {
            let mut reloaded = base.clone();
            assert!(apply_hls_directives(&mut reloaded, invalid).is_err());
            assert_eq!(reloaded, base);
        }
        assert!(apply_hls_directives(&mut base.join("/other").unwrap(), "_HLS_part=2").is_err());
    }

    #[test]
    fn unsatisfied_range_exposes_only_a_valid_numeric_length() {
        for valid in ["bytes */10", "BYTES */10"] {
            assert_eq!(
                unsatisfied_length(&HeaderValue::from_str(valid).unwrap()),
                Some(10)
            );
        }
        for invalid in [
            "bytes 0-4/10",
            "items */10",
            "bytes */+10",
            "bytes */10, bytes */11",
        ] {
            assert_eq!(
                unsatisfied_length(&HeaderValue::from_str(invalid).unwrap()),
                None
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_external_admission_cannot_reopen_on_retry() {
        let (state, _) = watch::channel(ExternalState::Waiting);
        let requested = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(ExternalGate(state.clone(), requested.clone()));
        let mut admission = ExternalAdmission(state, requested);
        assert!(!admission.received_request());
        let waiting = tokio::spawn({
            let gate = gate.clone();
            async move { gate.admit().await }
        });
        assert!(admission.connected().await);
        tokio::time::advance(EXTERNAL_ADMISSION_TIMEOUT).await;
        assert!(!waiting.await.unwrap());
        assert!(admission.received_request());
        assert!(!admission.allow());
        assert!(!gate.admit().await);
    }

    #[tokio::test]
    async fn trickled_prefix_has_an_absolute_deadline() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let received = socket.read(&mut request).await.unwrap();
            assert!(received > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n#")
                .await
                .unwrap();
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                if socket.write_all(b"x").await.is_err() {
                    break;
                }
            }
        });
        let mut response = reqwest::get(format!("http://{address}/")).await.unwrap();
        let error = sniff_until(
            &mut response,
            tokio::time::Instant::now() + Duration::from_millis(30),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        server.abort();
    }

    const TEST_UPSTREAM_PORT: u16 = 1;

    #[tokio::test(start_paused = true)]
    async fn unbounded_live_stream_survives_bursty_backpressure_past_15s() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xaa; 184]].concat())
            .collect();
        let expected_len = burst.len() * 2;
        let provider_burst = burst.clone();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            // Two large bursts exceed the 64 KiB duplex buffer, forcing downstream backpressure.
            socket.write_all(&provider_burst).await.unwrap();
            socket.write_all(&provider_burst).await.unwrap();
            let _ = socket.shutdown().await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let mut response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        let mut received = 0usize;
        // Read the first chunk, then simulate a player legitimately playing out a bursty
        // startup buffer for 20 s (> 15 s) before resuming reads.
        let first = response.chunk().await.unwrap().unwrap();
        received += first.len();
        tokio::time::sleep(Duration::from_secs(20)).await;
        while let Some(chunk) = response.chunk().await.unwrap() {
            received += chunk.len();
        }
        provider.await.unwrap();
        assert_eq!(relay.write_timeouts(), 0);
        assert_eq!(received, expected_len);
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn prefetched_live_spare_held_unread_behind_20s_cache_continues_on_handoff() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let primary_burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0x11; 184]].concat())
            .collect();
        let spare_burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0x22; 184]].concat())
            .collect();
        let expected_spare_len = spare_burst.len() * 2;
        let provider = tokio::spawn(async move {
            // Connection 1: active live response.
            let mut primary = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = primary.read(&mut req).await.unwrap();
            primary
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let primary_task = tokio::spawn(async move {
                let _ = primary.write_all(&primary_burst).await;
                tokio::time::sleep(Duration::from_secs(21)).await;
                let _ = primary.shutdown().await;
            });

            // Connection 2: prefetched live spare opened ~20 s before handoff.
            let mut spare = upstream.accept().await.unwrap();
            let _ = spare.read(&mut req).await.unwrap();
            spare
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            spare.write_all(&spare_burst).await.unwrap();
            spare.write_all(&spare_burst).await.unwrap();
            let _ = spare.shutdown().await;
            let _ = primary_task.await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let mut primary = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        let _ = primary.chunk().await.unwrap().unwrap();

        // Open prefetched spare on the same live relay and hold it unread for 20 s
        // while the primary plays out its cache.
        let mut spare = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_secs(20)).await;
        drop(primary);

        // Handoff: begin reading the prefetched spare and confirm full continuation.
        let mut spare_received = 0usize;
        while let Some(chunk) = spare.chunk().await.unwrap() {
            spare_received += chunk.len();
        }
        provider.await.unwrap();
        assert_eq!(relay.write_timeouts(), 0);
        assert_eq!(spare_received, expected_spare_len);
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn non_live_chunked_response_keeps_15s_downstream_write_deadline() {
        let log = crate::test_log::window();
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        // Non-live relay (start_with_policy) must NOT infer live from missing Content-Length.
        let relay = PlaybackRelay::start_with_policy(
            &format!("http://127.0.0.1:{port}/vod.ts"),
            &[],
            policy,
        )
        .unwrap();

        let body: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xab; 184]].concat())
            .collect();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = socket.write_all(&body).await;
            let _ = socket.write_all(&body).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        let line = response_end(&log, &relay, log::Level::Info).await;
        assert!(
            line.ends_with(": the player stopped reading for 15 s"),
            "{line}"
        );
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn live_relay_error_response_keeps_15s_downstream_write_deadline() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let error_body = vec![b'e'; 256 * 1024];
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = socket.write_all(&error_body).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn manifest_send_enforces_15s_total_deadline_against_trickle_reader() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.m3u8"),
            &[],
            policy,
        )
        .unwrap();

        // Build a large (~256 KiB) synthetic HLS manifest exceeding the 64 KiB duplex buffer.
        let mut manifest = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n");
        for i in 0..4000 {
            manifest.push_str(&format!("#EXTINF:4.0,\nseg-{i:06}.ts\n"));
        }
        let manifest_bytes = manifest.into_bytes();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                manifest_bytes.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&manifest_bytes).await.unwrap();
            let _ = socket.shutdown().await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let mut response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        // Trickle one chunk every 6 s across > 15 s total time: strict 15 s total deadline
        // must still fire so global manifest_slots cannot be starved.
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_secs(6)).await;
            assert!(response.chunk().await.unwrap().is_some());
        }
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(relay.write_timeouts(), 1);
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn live_relay_finite_response_keeps_15s_downstream_write_deadline() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/segment.ts"),
            &[],
            policy,
        )
        .unwrap();

        let body: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xbc; 184]].concat())
            .collect();
        let body_len = body.len();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            let _ = socket.write_all(&body).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn live_relay_partial_content_without_length_keeps_15s_deadline() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let body: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xbd; 184]].concat())
            .collect();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp2t\r\nContent-Range: bytes 0-192511/192512\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = socket.write_all(&body).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn finite_response_keeps_15s_downstream_write_deadline() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_with_policy(
            &format!("http://127.0.0.1:{port}/recording.ts"),
            &[],
            policy,
        )
        .unwrap();

        let body: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xbb; 184]].concat())
            .collect();
        let body_len = body.len();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            let _ = socket.write_all(&body).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        // Hold the finite response unread past the 15 s deadline.
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn unbounded_live_stream_still_enforces_bounded_idle_write_timeout() {
        let log = crate::test_log::window();
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xcc; 184]].concat())
            .collect();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = socket.write_all(&burst).await;
            let _ = socket.write_all(&burst).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        // Still alive at 45 s; timed out once past the 60 s live idle deadline.
        tokio::time::sleep(Duration::from_secs(45)).await;
        assert_eq!(relay.write_timeouts(), 0);
        tokio::time::sleep(Duration::from_secs(16)).await;
        assert_eq!(relay.write_timeouts(), 1);
        let line = response_end(&log, &relay, log::Level::Info).await;
        assert!(
            line.ends_with(": the player stopped reading for 60 s"),
            "{line}"
        );
        provider.abort();
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn unbounded_live_stream_cancellation_unblocks_backpressured_write() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xdd; 184]].concat())
            .collect();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = socket.write_all(&burst).await;
            let _ = socket.write_all(&burst).await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let _response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        // Let the relay block on downstream write, then verify shutdown does not wait 60 s.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let shutdown_started = tokio::time::Instant::now();
        relay.shutdown().await;
        assert!(
            shutdown_started.elapsed() < Duration::from_secs(1),
            "shutdown must cancel blocked downstream writes immediately"
        );
        provider.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn slow_advancing_live_reader_resets_idle_write_deadline() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        let relay = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy,
        )
        .unwrap();

        let burst: Vec<u8> = (0..2048)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0xee; 184]].concat())
            .collect();
        let expected_len = burst.len();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            socket.write_all(&burst).await.unwrap();
            let _ = socket.shutdown().await;
        });

        let relay_url = Url::parse(relay.url()).unwrap();
        let mut response = crate::test_transport::get(&relay_url, Duration::from_secs(180))
            .await
            .unwrap()
            .unwrap();
        let mut received = 0usize;
        let mut since_pause = 0usize;
        // Drain 64 KiB every 20 s across > 60 s total elapsed time so the relay makes
        // steady write progress and resets the live 60 s idle deadline without timing out.
        let started = tokio::time::Instant::now();
        while let Some(chunk) = response.chunk().await.unwrap() {
            received += chunk.len();
            since_pause += chunk.len();
            if since_pause >= 64 * 1024 {
                since_pause = 0;
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
        }
        assert!(started.elapsed() > LIVE_DOWNSTREAM_WRITE_TIMEOUT);
        provider.await.unwrap();
        assert_eq!(relay.write_timeouts(), 0);
        assert_eq!(received, expected_len);
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn two_layer_live_passthrough_and_player_relay_survive_backpressure_past_15s() {
        let _inline = use_inline_relay_runtime();
        let port = TEST_UPSTREAM_PORT;
        let mut upstream = crate::test_transport::Listener::bind(port);
        let policy = PlaybackPolicy {
            public_only: false,
            ..Default::default()
        };
        // Layer 1: runtime passthrough relay started as live; Layer 2: player-facing live relay.
        let passthrough = PlaybackRelay::start_live_with_policy(
            &format!("http://127.0.0.1:{port}/live.ts"),
            &[],
            policy.clone(),
        )
        .unwrap();
        let player_relay =
            PlaybackRelay::start_live_with_policy(passthrough.url(), &[], policy).unwrap();

        let burst: Vec<u8> = (0..1024)
            .flat_map(|_| [[0x47u8, 0x01, 0x00, 0x10].as_slice(), &[0x77; 184]].concat())
            .collect();
        let expected_len = burst.len() * 3;
        let provider_burst = burst.clone();
        let provider = tokio::spawn(async move {
            let mut socket = upstream.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = socket.read(&mut req).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            // Three bursts fill both 64 KiB duplex hops, backpressuring both relays.
            for _ in 0..3 {
                socket.write_all(&provider_burst).await.unwrap();
            }
            let _ = socket.shutdown().await;
        });

        let relay_url = Url::parse(player_relay.url()).unwrap();
        let mut response = crate::test_transport::get(&relay_url, Duration::from_secs(120))
            .await
            .unwrap()
            .unwrap();
        let first = response.chunk().await.unwrap().unwrap();
        let mut received = first.len();
        tokio::time::sleep(Duration::from_secs(20)).await;
        while let Some(chunk) = response.chunk().await.unwrap() {
            received += chunk.len();
        }
        provider.await.unwrap();
        assert_eq!(passthrough.write_timeouts(), 0);
        assert_eq!(player_relay.write_timeouts(), 0);
        assert_eq!(received, expected_len);
        player_relay.shutdown().await;
        passthrough.shutdown().await;
    }
}
