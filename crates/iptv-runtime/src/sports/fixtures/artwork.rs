//! Owner-local, rights-gated raster artwork for visible Sports rows.

#[cfg(feature = "native")]
mod disk;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::{Future, pending, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::Poll;
use std::time::Duration;

use futures_channel::oneshot;
use iptv_core::sports::TeamKey;
use iptv_import::{BodyStream, CancelToken, Fetch};
use iptv_providers::{HttpRequest, content_url};
use tokio::sync::Semaphore;

use crate::Runtime;
use crate::network::{Client, Network, NetworkConfig};
use crate::store_service::Services;
use crate::time::Instant;

use super::{FixtureError, LogoCandidate};

const MAX_URL: usize = 4 * 1024;
const MAX_ORIGINS: usize = 8;
const MAX_TEXT: usize = 256;
const MAX_BYTES: usize = 512 * 1024;
const MAX_SIDE: u32 = 2048;
const MAX_ENTRIES: usize = 64;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const PARALLEL: usize = 2;
const MAX_WAITERS: usize = 16;
const SUCCESS_TTL: i64 = 24 * 60 * 60;
const FAILURE_TTL: i64 = 60;
const DEADLINE: Duration = Duration::from_secs(8);

/// Header validation from the renderer's existing raster decoder.
pub type ArtworkProbe = fn(&[u8]) -> Option<(u32, u32)>;

/// Explicit permission to use one provider's artwork from listed origins.
/// The host supplies this policy after reviewing source rights and user settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtworkPolicy {
    provider: String,
    revision: String,
    origins: Vec<String>,
}

impl ArtworkPolicy {
    /// Validates a reviewed provider policy and its exact HTTPS origins.
    pub fn new(provider: &str, revision: &str, origins: &[&str]) -> Option<Self> {
        if !bounded(provider)
            || !bounded(revision)
            || origins.is_empty()
            || origins.len() > MAX_ORIGINS
            || origins.iter().any(|origin| {
                !https_address(origin)
                    || origin.strip_prefix("https://").is_none_or(|host| {
                        host.strip_suffix('/').unwrap_or(host).contains(['/', '?'])
                    })
            })
        {
            return None;
        }
        let mut origins: Vec<_> = origins
            .iter()
            .map(|origin| origin.trim_end_matches('/').to_owned())
            .collect();
        origins.sort_unstable();
        origins.dedup();
        Some(Self {
            provider: provider.into(),
            revision: revision.into(),
            origins,
        })
    }

    fn allows(&self, provider: &str, href: &str) -> bool {
        self.provider == provider
            && https_address(href)
            && self
                .origins
                .iter()
                .any(|origin| content_url::same_http_origin(origin, href))
    }
}

/// Only an active Sports view requests artwork. The caller requests assets
/// for visible or near-visible rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtworkVisibility {
    /// Rendering or about to render. Bounded fetches can run.
    Visible,
    /// No outstanding network work should remain.
    #[default]
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::sports) enum TeamLogoSource {
    Scoreboard,
    Directory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::sports) enum TeamLogoObservation {
    Current,
    Retained,
}

/// Projected logo metadata for a Sports row. Use [`ArtworkCache`] to resolve
/// it to bytes under the host's approved artwork policy.
#[derive(Clone, PartialEq, Eq)]
pub struct TeamLogo {
    provider: String,
    candidate: LogoCandidate,
    source: TeamLogoSource,
    observation: TeamLogoObservation,
}

impl fmt::Debug for TeamLogo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TeamLogo")
            .field("team", &self.candidate.team)
            .field("source", &self.source)
            .field("variant", &self.candidate.variant)
            .finish_non_exhaustive()
    }
}

impl TeamLogo {
    // Provider observations do not report a byte revision. The cache also
    // keys by exact URL, variant, team, and the owner's reviewed policy.
    const REVISION: &str = "fixture-team-logo-v1";

    pub(in crate::sports) fn new(
        provider: &str,
        candidate: LogoCandidate,
        source: TeamLogoSource,
        observation: TeamLogoObservation,
    ) -> Option<Self> {
        (bounded(provider)
            && bounded(&candidate.team.0)
            && matches!(candidate.variant.as_deref(), None | Some("dark" | "light"))
            && https_address(&candidate.href)
            && !candidate.href.contains('?')
            && content_url::validate_uncredentialed_http(&candidate.href).is_ok()
            && content_url::validate(&candidate.href).is_ok())
        .then(|| Self {
            provider: provider.to_owned(),
            candidate,
            source,
            observation,
        })
    }

    /// Whether this observation can refresh an approved asset on a cache miss.
    pub fn has_current_metadata(&self) -> bool {
        self.observation == TeamLogoObservation::Current
    }

    pub(in crate::sports) fn priority(&self, dark_background: bool) -> Option<u8> {
        let variant_rank = match self.candidate.variant.as_deref() {
            Some("dark") if dark_background => 0,
            Some("light") if !dark_background => 0,
            None => 1,
            _ => return None,
        };
        Some(
            match self.source {
                TeamLogoSource::Scoreboard => 0,
                TeamLogoSource::Directory => 2,
            } + variant_rank,
        )
    }

    pub(in crate::sports) fn cache_identity(&self) -> (&str, &LogoCandidate) {
        (&self.provider, &self.candidate)
    }

    pub(in crate::sports) fn source(&self) -> TeamLogoSource {
        self.source
    }
}

/// Bounded raster bytes that the renderer can consume without fetching a URL.
#[derive(Clone, PartialEq, Eq)]
pub struct VettedArtwork {
    bytes: Arc<[u8]>,
    dimensions: (u32, u32),
}

impl fmt::Debug for VettedArtwork {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VettedArtwork")
            .field("len", &self.bytes.len())
            .field("dimensions", &self.dimensions)
            .finish()
    }
}

impl VettedArtwork {
    /// The encoded image. Its declared pixel extent passed the decoder's probe.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Width and height in pixels from the renderer's header probe.
    pub fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }
}

type Outcome = Result<Option<VettedArtwork>, FixtureError>;
type Reply = oneshot::Sender<Outcome>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Asset {
    team: TeamKey,
    href: String,
    variant: Option<String>,
    revision: String,
}

impl Asset {
    fn from_candidate(candidate: &LogoCandidate, revision: &str) -> Option<Self> {
        if !bounded(&candidate.team.0)
            || candidate
                .variant
                .as_deref()
                .is_some_and(|variant| !bounded(variant))
            || !bounded(revision)
        {
            return None;
        }
        Some(Self {
            team: candidate.team.clone(),
            href: candidate.href.clone(),
            variant: candidate.variant.clone(),
            revision: revision.into(),
        })
    }

    fn size(&self) -> usize {
        self.team.0.len()
            + self.href.len()
            + self.variant.as_ref().map_or(0, String::len)
            + self.revision.len()
    }
}

fn bounded(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_TEXT && !text.chars().any(char::is_control)
}

fn https_address(address: &str) -> bool {
    address.len() <= MAX_URL
        && !address.contains(['#', '\\'])
        && !address
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        && address.strip_prefix("https://").is_some_and(|rest| {
            rest.split(['/', '?'])
                .next()
                .is_some_and(|authority| !authority.is_empty() && !authority.contains('@'))
        })
        && content_url::validate_uncredentialed_http(address).is_ok()
        && content_url::validate(address).is_ok()
}

#[derive(Default)]
struct State {
    policy: Option<ArtworkPolicy>,
    visibility: ArtworkVisibility,
    generation: u64,
    ticket: u64,
    entries: VecDeque<Entry>,
    in_flight: BTreeMap<Asset, Flight>,
    lifetime: CancelToken,
}

struct Entry {
    asset: Asset,
    loaded: Option<VettedArtwork>,
    fetched: i64,
    expires: i64,
}

impl Entry {
    fn valid(&self, now: i64) -> bool {
        let ttl = if self.loaded.is_some() {
            SUCCESS_TTL
        } else {
            FAILURE_TTL
        };
        now < self.expires && (0..ttl).contains(&now.saturating_sub(self.fetched))
    }

    fn size(&self) -> usize {
        self.asset.size() + self.loaded.as_ref().map_or(0, |art| art.bytes.len())
    }
}

struct Flight {
    ticket: u64,
    cancel: CancelToken,
    waiters: Vec<Reply>,
}

impl State {
    fn cached(&mut self, asset: &Asset, now: i64) -> Option<Option<VettedArtwork>> {
        self.entries
            .retain(|entry| entry.fetched > now || entry.valid(now));
        let at = self
            .entries
            .iter()
            .position(|entry| &entry.asset == asset && entry.fetched <= now)?;
        let cached = self.entries.remove(at)?;
        let result = cached.loaded.clone();
        self.entries.push_back(cached);
        Some(result)
    }

    fn retain_result(&mut self, asset: Asset, loaded: Option<VettedArtwork>, fetched: i64) {
        self.retain_until(asset, loaded, fetched, i64::MAX);
    }

    fn retain_until(
        &mut self,
        asset: Asset,
        loaded: Option<VettedArtwork>,
        fetched: i64,
        expires: i64,
    ) {
        self.entries.retain(|entry| {
            entry.asset != asset && (entry.fetched > fetched || entry.valid(fetched))
        });
        let newest = Entry {
            asset,
            loaded,
            fetched,
            expires,
        };
        let mut total = self.entries.iter().map(Entry::size).sum::<usize>() + newest.size();
        while total > CACHE_BYTES || self.entries.len() >= MAX_ENTRIES {
            let Some(oldest) = self.entries.pop_front() else {
                return;
            };
            total -= oldest.size();
        }
        self.entries.push_back(newest);
    }

    fn invalidate(&mut self) -> BTreeMap<Asset, Flight> {
        self.generation = self.generation.wrapping_add(1);
        std::mem::take(&mut self.in_flight)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.lifetime.cancel();
        cancel_flights(self.invalidate());
    }
}

fn cancel_flights(flights: BTreeMap<Asset, Flight>) {
    for (_, flight) in flights {
        flight.cancel.cancel();
        reply(flight.waiters, &Err(FixtureError::Canceled));
    }
}

fn reply(waiters: Vec<Reply>, result: &Outcome) {
    for waiter in waiters {
        let _ = waiter.send(result.clone());
    }
}

#[derive(Clone)]
struct Transport {
    network: Arc<dyn Network>,
    client: Arc<OnceLock<Result<Client, FixtureError>>>,
    permits: Arc<Semaphore>,
    probe: ArtworkProbe,
    #[cfg(feature = "native")]
    reads: Arc<Semaphore>,
    #[cfg(feature = "native")]
    updates: Arc<Mutex<()>>,
}

impl Transport {
    async fn request(&self, href: &str) -> Outcome {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| FixtureError::Canceled)?;
        let client = self.client.get_or_init(|| {
            self.network
                .client(&config())
                .map_err(|_| FixtureError::Transport)
        });
        download(client.as_ref().map_err(Clone::clone)?, href, self.probe)
            .await
            .map(Some)
    }
}

fn config() -> NetworkConfig {
    NetworkConfig {
        user_agent: "Patina-Sports-Artwork".to_owned(),
        request_timeout: DEADLINE,
        read_timeout: Duration::from_secs(3),
        max_redirects: 0,
        max_buffered_bytes: MAX_BYTES,
        max_streamed_bytes: MAX_BYTES as u64,
        allow_files: false,
        #[cfg(debug_assertions)]
        allow_private_fixture: false,
    }
}

async fn download(
    client: &Client,
    href: &str,
    probe: ArtworkProbe,
) -> Result<VettedArtwork, FixtureError> {
    let mut request =
        HttpRequest::get(href).with_header("Accept", "image/png,image/jpeg,image/webp");
    request.public_only = true;
    let mut response = client.fetch_stream(request).await.map_err(network_error)?;
    if response.status != 200 || !response.same_request_origin {
        return Err(FixtureError::InvalidResponse);
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response.body.next_chunk().await.map_err(network_error)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return Err(FixtureError::LimitExceeded);
        }
        bytes.extend_from_slice(&chunk);
    }

    vet(bytes, probe)
}

fn vet(bytes: Vec<u8>, probe: ArtworkProbe) -> Result<VettedArtwork, FixtureError> {
    if !(bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")))
    {
        return Err(FixtureError::InvalidResponse);
    }
    let Some((width, height)) = probe(&bytes) else {
        return Err(FixtureError::InvalidResponse);
    };
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(FixtureError::LimitExceeded);
    }
    Ok(VettedArtwork {
        bytes: Arc::from(bytes),
        dimensions: (width, height),
    })
}

fn network_error(error: iptv_import::FetchError) -> FixtureError {
    match error.kind {
        iptv_import::FetchErrorKind::TooLarge => FixtureError::LimitExceeded,
        iptv_import::FetchErrorKind::Redirect => FixtureError::InvalidResponse,
        _ => FixtureError::Transport,
    }
}

/// A locally available team logo and its refresh status.
#[derive(Debug)]
pub struct RestoredLogo {
    /// Vetted bytes that can be displayed immediately.
    pub image: VettedArtwork,
    /// Refresh when current metadata permits it and no retry cooldown applies.
    pub stale: bool,
}

/// Weak handles let consent changes cancel active rows even before the UI
/// observes the new setting. They do not extend the lifetime of the cache.
#[derive(Default)]
pub(in crate::sports) struct ArtworkRegistry {
    caches: std::cell::RefCell<Vec<Weak<Mutex<State>>>>,
    purged: std::cell::Cell<bool>,
    #[cfg(feature = "native")]
    updates: Arc<Mutex<()>>,
}

impl ArtworkRegistry {
    fn track(&self, cache: &ArtworkCache) {
        self.purged.set(false);
        let mut caches = self.caches.borrow_mut();
        caches.retain(|weak| weak.strong_count() > 0);
        caches.push(Arc::downgrade(&cache.state));
    }

    pub(super) fn consent(&self, consent: super::FixtureConsent, owner: &Services) {
        if consent == super::FixtureConsent::OptedIn {
            self.purged.set(false);
            return;
        }
        let mut purge = !self.purged.replace(true);
        let caches: Vec<_> = self
            .caches
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for cache in caches {
            if let Ok(mut state) = cache.lock()
                && state.policy.take().is_some()
            {
                purge = true;
                state.entries.clear();
                let flights = state.invalidate();
                drop(state);
                cancel_flights(flights);
            }
        }
        if purge {
            #[cfg(feature = "native")]
            disk::purge(owner);
            #[cfg(not(feature = "native"))]
            let _ = owner;
        }
    }
}

/// One renderer-facing cache tied to a runtime owner. Construct once for the
/// owner and share it across rows. Native owners also keep a bounded private disk cache.
#[derive(Clone)]
pub struct ArtworkCache {
    owner: Services,
    transport: Option<Transport>,
    state: Arc<Mutex<State>>,
}

impl fmt::Debug for ArtworkCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ArtworkCache")
            .finish_non_exhaustive()
    }
}

impl ArtworkCache {
    /// Reads already vetted bytes for a projected team logo.
    pub fn cached_team_logo(&self, logo: &TeamLogo, now: i64) -> Option<VettedArtwork> {
        self.cached(&logo.provider, &logo.candidate, TeamLogo::REVISION, now)
    }

    /// Restores a logo without network access. Fresh hits also populate RAM.
    /// A stale hit can be displayed while a current observation refreshes it.
    pub async fn restore_team_logo(&self, logo: &TeamLogo, now: i64) -> Option<RestoredLogo> {
        if let Some(image) = self.cached_team_logo(logo, now) {
            return Some(RestoredLogo {
                image,
                stale: false,
            });
        }
        #[cfg(feature = "native")]
        return self.restore_disk(logo, now).await;
        #[cfg(not(feature = "native"))]
        None
    }

    /// Resolves a projected team logo through the approved provider and origin policy.
    /// Retained metadata can reuse already vetted bytes until their own expiry.
    pub async fn fetch_team_logo(
        &self,
        logo: &TeamLogo,
        now: i64,
    ) -> Result<Option<VettedArtwork>, FixtureError> {
        match logo.observation {
            TeamLogoObservation::Current => {
                self.fetch(&logo.provider, &logo.candidate, TeamLogo::REVISION, now)
                    .await
            }
            TeamLogoObservation::Retained => Ok(self.cached_team_logo(logo, now)),
        }
    }

    fn new(runtime: &Runtime, network: Option<Arc<dyn Network>>, probe: ArtworkProbe) -> Self {
        let owner = runtime.services();
        let registry = &runtime.sports_state().artwork;
        let state = State::default();
        let lifetime = state.lifetime.clone();
        let cache = Self {
            owner,
            transport: network.map(|network| Transport {
                network,
                client: Arc::new(OnceLock::new()),
                permits: Arc::new(Semaphore::new(PARALLEL)),
                probe,
                #[cfg(feature = "native")]
                reads: Arc::new(Semaphore::new(PARALLEL)),
                #[cfg(feature = "native")]
                updates: registry.updates.clone(),
            }),
            state: Arc::new(Mutex::new(state)),
        };
        if cache.transport.is_some() {
            let state = Arc::downgrade(&cache.state);
            let owner = cache.owner.clone();
            drop(cache.owner.spawn(async move {
                until_canceled(&owner, &lifetime, pending::<()>()).await;
                if let Some(state) = state.upgrade() {
                    let flights = if let Ok(mut state) = state.lock() {
                        state.policy = None;
                        state.entries.clear();
                        state.invalidate()
                    } else {
                        return;
                    };
                    cancel_flights(flights);
                }
            }));
        }
        registry.track(&cache);
        cache
    }

    /// Installs reviewed rights for this owner. Disable or replace the policy
    /// to cancel outstanding fetches and purge both positive and negative entries.
    pub fn set_policy(&self, policy: Option<ArtworkPolicy>) {
        let policy = self
            .transport
            .as_ref()
            .filter(|_| self.owner.is_current())
            .and(policy);
        let flights = if let Ok(mut state) = self.state.lock() {
            if state.policy == policy {
                return;
            }
            #[cfg(feature = "native")]
            if state.policy.is_some() && self.owner.is_current() {
                disk::purge(&self.owner);
            }
            state.policy = policy;
            state.entries.clear();
            state.invalidate()
        } else {
            return;
        };
        cancel_flights(flights);
    }

    /// Stops network work when Sports is hidden or the app backgrounds.
    /// Existing approved cache entries can be used when Sports comes back.
    pub fn set_visibility(&self, visibility: ArtworkVisibility) {
        let flights = if let Ok(mut state) = self.state.lock() {
            if state.visibility == visibility {
                return;
            }
            state.visibility = visibility;
            if visibility == ArtworkVisibility::Visible {
                return;
            }
            state.invalidate()
        } else {
            return;
        };
        cancel_flights(flights);
    }

    /// Reads any vetted bytes for this exact team, variant and asset revision.
    /// The view renders initials while artwork is unavailable.
    pub fn cached(
        &self,
        provider: &str,
        candidate: &LogoCandidate,
        revision: &str,
        now: i64,
    ) -> Option<VettedArtwork> {
        if !self.owner.is_current() {
            self.set_policy(None);
            return None;
        }
        let mut state = self.state.lock().ok()?;
        let policy = state.policy.as_ref()?;
        if !policy.allows(provider, &candidate.href) {
            return None;
        }
        let asset = Asset::from_candidate(candidate, revision)?;
        state.cached(&asset, now).flatten()
    }

    /// Resolves vetted bytes for an approved candidate. Concurrent requests for
    /// one asset share a bounded fetch; failures temporarily fall back to initials.
    ///
    /// # Errors
    ///
    /// Returns an error when the origin or host is unsupported, the owner or
    /// policy retired, or the fetch budget is busy.
    pub async fn fetch(
        &self,
        provider: &str,
        candidate: &LogoCandidate,
        revision: &str,
        now: i64,
    ) -> Result<Option<VettedArtwork>, FixtureError> {
        let transport = self.transport.clone().ok_or(FixtureError::Unsupported)?;
        if !self.owner.is_current() {
            self.set_policy(None);
            return Err(FixtureError::Canceled);
        }

        let (generation, mut waiter, work) = {
            let mut state = self.state.lock().map_err(|_| FixtureError::Canceled)?;
            if !state
                .policy
                .as_ref()
                .is_some_and(|policy| policy.allows(provider, &candidate.href))
            {
                return Err(FixtureError::Unsupported);
            }
            if state.visibility != ArtworkVisibility::Visible {
                return Err(FixtureError::Canceled);
            }
            let asset =
                Asset::from_candidate(candidate, revision).ok_or(FixtureError::InvalidResponse)?;
            if let Some(cached) = state.cached(&asset, now) {
                return Ok(cached);
            }
            let (sender, receiver) = oneshot::channel();
            let generation = state.generation;
            let (ticket, work) = if let Some(flight) = state.in_flight.get_mut(&asset) {
                flight.waiters.retain(|waiter| !waiter.is_canceled());
                if flight.waiters.len() == MAX_WAITERS {
                    return Err(FixtureError::Busy);
                }
                flight.waiters.push(sender);
                (flight.ticket, None)
            } else {
                if state.in_flight.len() == PARALLEL {
                    return Err(FixtureError::Busy);
                }
                state.ticket = state.ticket.wrapping_add(1);
                let cancel = CancelToken::new();
                let ticket = state.ticket;
                state.in_flight.insert(
                    asset.clone(),
                    Flight {
                        ticket,
                        cancel: cancel.clone(),
                        waiters: vec![sender],
                    },
                );
                (
                    ticket,
                    Some(Work {
                        asset: asset.clone(),
                        transport,
                        now,
                        ticket,
                        cancel,
                        state: Arc::downgrade(&self.state),
                    }),
                )
            };
            let waiter = Waiter {
                receiver,
                asset,
                ticket,
                state: &self.state,
            };
            (generation, waiter, work)
        };

        if let Some(work) = work {
            let owner = self.owner.clone();
            drop(self.owner.spawn(work.run(owner)));
        }
        let result = (&mut waiter.receiver)
            .await
            .unwrap_or(Err(FixtureError::Canceled));
        if self.owner.is_current()
            && self
                .state
                .lock()
                .is_ok_and(|state| state.generation == generation)
        {
            result
        } else {
            Err(FixtureError::Canceled)
        }
    }
}

struct Waiter<'a> {
    receiver: oneshot::Receiver<Outcome>,
    asset: Asset,
    ticket: u64,
    state: &'a Mutex<State>,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.receiver.close();
        let abandoned = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let Some(flight) = state
                .in_flight
                .get_mut(&self.asset)
                .filter(|flight| flight.ticket == self.ticket)
            else {
                return;
            };
            flight.waiters.retain(|waiter| !waiter.is_canceled());
            if !flight.waiters.is_empty() {
                return;
            }
            state.in_flight.remove(&self.asset)
        };
        if let Some(flight) = abandoned {
            // The next row may reserve this slot immediately. The worker
            // still owns its transport permit until cancellation is polled.
            flight.cancel.cancel();
        }
    }
}

struct Work {
    asset: Asset,
    transport: Transport,
    now: i64,
    ticket: u64,
    cancel: CancelToken,
    state: Weak<Mutex<State>>,
}

impl Work {
    async fn run(self, owner: Services) {
        let until = Instant::now() + DEADLINE;
        let attempt = until_canceled(
            &owner,
            &self.cancel,
            self.transport.request(&self.asset.href),
        );
        let loaded = owner
            .timeout_at(until, attempt)
            .await
            .unwrap_or(Some(Err(FixtureError::Transport)));
        #[cfg(feature = "native")]
        if let Some(Ok(Some(image))) = &loaded
            && self.asset.revision == TeamLogo::REVISION
        {
            self.save_disk(&owner, image).await;
        }
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let (waiters, result) = {
            let Ok(mut state) = state.lock() else {
                return;
            };
            let Some(flight) = self.take(&mut state) else {
                return;
            };
            let result = if let Some(loaded) = loaded
                && owner.is_current()
                && !self.cancel.is_canceled()
            {
                let vetted = loaded.ok().flatten();
                state.retain_result(self.asset.clone(), vetted.clone(), self.now);
                Ok(vetted)
            } else {
                Err(FixtureError::Canceled)
            };
            (flight.waiters, result)
        };
        reply(waiters, &result);
    }

    fn take(&self, state: &mut State) -> Option<Flight> {
        state
            .in_flight
            .get(&self.asset)
            .filter(|flight| flight.ticket == self.ticket)?;
        state.in_flight.remove(&self.asset)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let flight = self.state.upgrade().and_then(|state| {
            let mut state = state.lock().ok()?;
            self.take(&mut state)
        });
        if let Some(flight) = flight {
            flight.cancel.cancel();
            reply(flight.waiters, &Err(FixtureError::Canceled));
        }
    }
}

async fn until_canceled<T>(
    owner: &Services,
    cancel: &CancelToken,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut work = pin!(work);
    let mut canceled = pin!(cancel.canceled());
    let mut closed = pin!(owner.closed());
    poll_fn(|cx| {
        if canceled.as_mut().poll(cx).is_ready() || closed.as_mut().poll(cx).is_ready() {
            Poll::Ready(None)
        } else {
            work.as_mut().poll(cx).map(Some)
        }
    })
    .await
}

impl Runtime {
    /// Creates a cache bound to this runtime owner. The current browser
    /// transport lacks a per-request guarantee against redirects, so only
    /// the native adapter can fetch artwork.
    pub fn sports_artwork(&self, probe: ArtworkProbe) -> ArtworkCache {
        #[cfg(feature = "native")]
        let network = Some(Arc::new(crate::native::network::NativeNetwork) as Arc<dyn Network>);
        #[cfg(not(feature = "native"))]
        let network = None;
        ArtworkCache::new(self, network, probe)
    }
}

#[cfg(all(test, feature = "native"))]
pub(in crate::sports) use tests::assert_retained_logo_cache_reuse;

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use crate::network::{Body, Chunks, NetFuture};
    use crate::{Ports, model::DatabaseKey};
    use iptv_import::{FetchError, StreamingResponse};
    use iptv_providers::HttpResponse;
    use std::task::{Context, Waker};
    use tokio::sync::mpsc;

    const PROVIDER: &str = "generated-artwork";
    const ORIGIN: &str = "https://art.synthetic.invalid";
    const NOW: i64 = 4_000;

    struct Response {
        status: u16,
        same_origin: bool,
        bytes: Vec<u8>,
    }

    impl Response {
        fn good() -> Self {
            Self {
                status: 200,
                same_origin: true,
                bytes: png(32, 48),
            }
        }
    }

    enum Script {
        Ready(Response),
        Held(oneshot::Receiver<Response>),
    }

    #[derive(Clone)]
    struct FakeNetwork {
        responses: Arc<Mutex<VecDeque<Script>>>,
        started: mpsc::UnboundedSender<HttpRequest>,
    }

    impl Network for FakeNetwork {
        fn client(&self, config: &NetworkConfig) -> Result<Client, FetchError> {
            assert_eq!(config.max_redirects, 0);
            assert_eq!(config.max_streamed_bytes, MAX_BYTES as u64);
            assert!(!config.allow_files);
            #[cfg(debug_assertions)]
            assert!(!config.allow_private_fixture);
            Ok(Client::new(self.clone(), config.clone()))
        }
    }

    impl crate::network::Transport for FakeNetwork {
        fn elapsed(&self) -> Duration {
            Duration::ZERO
        }

        fn sleep(&self, _: Duration) -> NetFuture<'_, ()> {
            Box::pin(std::future::ready(()))
        }

        fn fetch(&self, _: HttpRequest) -> NetFuture<'_, Result<HttpResponse, FetchError>> {
            panic!("artwork must bound a streamed body");
        }

        fn fetch_stream(
            &self,
            request: HttpRequest,
        ) -> NetFuture<'_, Result<StreamingResponse<Body>, FetchError>> {
            assert!(request.public_only);
            assert!(request.headers.iter().all(|(name, _)| {
                name.eq_ignore_ascii_case("accept") || name.eq_ignore_ascii_case("user-agent")
            }));
            let response = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("generated reply");
            self.started.send(request).expect("test request observer");
            Box::pin(async move {
                let response = match response {
                    Script::Ready(response) => response,
                    Script::Held(wait) => wait
                        .await
                        .expect("fixture releases the request or cancels it"),
                };
                Ok(StreamingResponse {
                    status: response.status,
                    same_request_origin: response.same_origin,
                    // Exercise the body budget even if the origin sends no length.
                    content_length: None,
                    body: Body::new(ChunksOnce(Some(response.bytes))),
                })
            })
        }
    }

    struct ChunksOnce(Option<Vec<u8>>);

    impl Chunks for ChunksOnce {
        fn next_chunk(&mut self) -> NetFuture<'_, Result<Option<Vec<u8>>, FetchError>> {
            Box::pin(std::future::ready(Ok(self.0.take())))
        }
    }

    fn runtime() -> (tempfile::TempDir, Runtime, tokio::runtime::Runtime) {
        let directory = tempfile::tempdir().expect("private fixture directory");
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes([0x76; 32]))
        }));
        owner.start_services();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("controlled test executor");
        (directory, owner, executor)
    }

    fn setup(
        owner: &Runtime,
        scripts: Vec<Script>,
    ) -> (ArtworkCache, mpsc::UnboundedReceiver<HttpRequest>) {
        let (started, observe) = mpsc::unbounded_channel();
        let client = FakeNetwork {
            responses: Arc::new(Mutex::new(scripts.into())),
            started,
        };
        let cache = ArtworkCache::new(owner, Some(Arc::new(client)), png_size);
        cache.set_policy(Some(policy("review-1")));
        cache.set_visibility(ArtworkVisibility::Visible);
        (cache, observe)
    }

    fn policy(revision: &str) -> ArtworkPolicy {
        ArtworkPolicy::new(PROVIDER, revision, &[ORIGIN]).expect("generated approval")
    }

    fn candidate(path: &str) -> LogoCandidate {
        LogoCandidate {
            team: TeamKey("northport".into()),
            href: format!("{ORIGIN}/{path}"),
            variant: Some("dark".into()),
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        // Synthetic extent header, matching what the NSH probe needs at this boundary.
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
        let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        Some((width, height))
    }

    async fn started(observe: &mut mpsc::UnboundedReceiver<HttpRequest>) -> HttpRequest {
        tokio::time::timeout(DEADLINE, observe.recv())
            .await
            .expect("request started")
            .expect("test client")
    }

    fn logo() -> TeamLogo {
        TeamLogo::new(
            PROVIDER,
            candidate("generated.png"),
            TeamLogoSource::Scoreboard,
            TeamLogoObservation::Current,
        )
        .unwrap()
    }

    #[test]
    fn restart_reuses_fresh_artwork_and_refreshes_stale_bytes_without_losing_the_offline_copy() {
        let (directory, owner, executor) = runtime();
        let current = logo();
        let mut retained = current.clone();
        retained.observation = TeamLogoObservation::Retained;
        let (cache, _observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        let expected = executor
            .block_on(cache.fetch_team_logo(&current, NOW))
            .unwrap()
            .unwrap();
        cache.set_visibility(ArtworkVisibility::Hidden);
        assert!(owner.flush_files(DEADLINE));
        drop(cache);
        drop(owner);

        let restarted = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes([0x76; 32]))
        }));
        restarted.start_services();
        let (cache, mut observe) = setup(
            &restarted,
            vec![
                Script::Ready(Response {
                    status: 503,
                    ..Response::good()
                }),
                Script::Ready(Response {
                    bytes: png(64, 96),
                    ..Response::good()
                }),
            ],
        );
        executor.block_on(async {
            let stale = NOW + 30 * 86_400;
            let mut variant = current.clone();
            variant.candidate.variant = None;
            let mut team = current.clone();
            team.candidate.team = TeamKey("other".into());
            let mut url = current.clone();
            url.candidate.href.push('x');
            for changed in [variant, team, url] {
                assert!(cache.restore_team_logo(&changed, NOW).await.is_none());
            }
            assert_eq!(
                cache
                    .restore_team_logo(&retained, stale - 1)
                    .await
                    .unwrap()
                    .image,
                expected
            );
            assert_eq!(
                cache
                    .fetch_team_logo(&current, stale - 1)
                    .await
                    .unwrap()
                    .as_ref(),
                Some(&expected)
            );
            assert!(cache.cached_team_logo(&current, stale).is_none());
            assert_eq!(
                cache
                    .restore_team_logo(&current, stale)
                    .await
                    .unwrap()
                    .image,
                expected
            );
            assert!(observe.try_recv().is_err());
            assert_eq!(cache.fetch_team_logo(&current, stale).await, Ok(None));
            assert!(observe.try_recv().is_ok());
            assert_eq!(
                cache
                    .restore_team_logo(&retained, stale + 1)
                    .await
                    .map(|hit| hit.image),
                Some(expected)
            );
            assert_eq!(cache.fetch_team_logo(&current, stale + 1).await, Ok(None));
            assert!(observe.try_recv().is_err());
            let refreshed = cache
                .fetch_team_logo(&current, stale + FAILURE_TTL)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(refreshed.dimensions(), (64, 96));
            assert!(observe.try_recv().is_ok());
            let (reopened, _requests) = setup(&restarted, vec![]);
            assert_eq!(
                reopened
                    .restore_team_logo(&current, stale + FAILURE_TTL)
                    .await
                    .map(|hit| hit.image),
                Some(refreshed)
            );
            reopened.set_policy(None);
            reopened.set_policy(Some(policy("review-1")));
            assert!(
                reopened
                    .restore_team_logo(&current, stale + FAILURE_TTL)
                    .await
                    .is_none()
            );
        });
    }

    #[test]
    fn delayed_disk_hit_preserves_a_newer_retry_cooldown() {
        let (_directory, owner, executor) = runtime();
        let (cache, _observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        let current = logo();
        executor.block_on(async {
            let image = cache.fetch_team_logo(&current, NOW).await.unwrap().unwrap();
            let (cache, mut observe) = setup(&owner, vec![]);
            let reads = &cache.transport.as_ref().unwrap().reads;
            let held = reads.acquire_many(PARALLEL as u32).await.unwrap();
            let mut restore = pin!(cache.restore_team_logo(&current, NOW));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(restore.as_mut().poll(&mut cx).is_pending());
            let asset = Asset::from_candidate(&current.candidate, TeamLogo::REVISION).unwrap();
            cache
                .state
                .lock()
                .unwrap()
                .retain_result(asset, None, NOW + 1);
            drop(held);
            let hit = restore.await.unwrap();
            assert_eq!(hit.image, image);
            assert!(!hit.stale);
            assert_eq!(cache.fetch_team_logo(&current, NOW + 2).await, Ok(None));
            assert!(observe.try_recv().is_err());
        });
    }

    #[test]
    fn revoking_fixture_consent_cancels_pending_artwork_before_a_late_response() {
        let (directory, owner, executor) = runtime();
        let (send, held) = oneshot::channel();
        let (cache, mut observe) = setup(&owner, vec![Script::Held(held)]);
        let current = logo();
        executor.block_on(async {
            let mut request = pin!(cache.fetch_team_logo(&current, NOW));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(request.as_mut().poll(&mut cx).is_pending());
            started(&mut observe).await;
            owner.set_sports_fixture_consent(crate::sports::fixtures::FixtureConsent::Disabled);
            let _ = send.send(Response::good());
            assert_eq!(request.await, Err(FixtureError::Canceled));
        });
        assert!(owner.flush_files(DEADLINE));
        assert!(
            !std::fs::read_dir(directory.path())
                .unwrap()
                .flatten()
                .any(|file| file
                    .file_name()
                    .to_string_lossy()
                    .starts_with("sports-logos-"))
        );
    }

    #[test]
    fn disabling_again_purges_logos_even_after_the_renderer_was_dropped() {
        use crate::sports::fixtures::FixtureConsent;
        let (_directory, owner, executor) = runtime();
        assert!(owner.configure_espn_sports());
        let (cache, _observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        owner.set_sports_fixture_consent(FixtureConsent::Disabled);
        owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
        cache.set_policy(Some(policy("review-1")));
        executor
            .block_on(cache.fetch_team_logo(&logo(), NOW))
            .unwrap()
            .unwrap();
        assert!(owner.flush_files(DEADLINE));
        drop(cache);
        owner.set_sports_fixture_consent(FixtureConsent::Disabled);
        assert!(owner.flush_files(DEADLINE));
        let (cache, _observe) = setup(&owner, vec![]);
        assert!(
            executor
                .block_on(cache.restore_team_logo(&logo(), NOW))
                .is_none()
        );
    }

    #[test]
    fn disabling_fixtures_before_opening_sports_removes_previous_logos() {
        let (directory, owner, executor) = runtime();
        let (cache, _observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        executor
            .block_on(cache.fetch_team_logo(&logo(), NOW))
            .unwrap()
            .unwrap();
        assert!(owner.flush_files(DEADLINE));
        drop(cache);
        drop(owner);

        let orphan = directory.path().join("sports-logos-v1-0.bin.tmp");
        std::fs::write(&orphan, png(32, 48)).unwrap();
        let restarted = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes([0x76; 32]))
        }));
        restarted.start_services();
        assert!(restarted.configure_espn_sports());
        restarted.set_sports_fixture_consent(crate::sports::fixtures::FixtureConsent::Disabled);
        assert!(restarted.flush_files(DEADLINE));
        assert!(!orphan.exists());
        let (cache, _observe) = setup(&restarted, vec![]);
        assert!(
            executor
                .block_on(cache.restore_team_logo(&logo(), NOW))
                .is_none()
        );
    }

    #[test]
    fn corrupted_disk_logo_is_a_miss_and_the_network_can_repair_it() {
        let (directory, owner, executor) = runtime();
        let (cache, _observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        executor
            .block_on(cache.fetch_team_logo(&logo(), NOW))
            .unwrap()
            .unwrap();
        assert!(owner.flush_files(DEADLINE));
        let path = std::fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .find(|file| {
                file.file_name()
                    .to_string_lossy()
                    .starts_with("sports-logos-")
            })
            .unwrap()
            .path();
        let mut damaged = std::fs::read(&path).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        std::fs::write(path, damaged).unwrap();
        let (cache, mut observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        assert!(
            executor
                .block_on(cache.restore_team_logo(&logo(), NOW))
                .is_none()
        );
        assert!(
            executor
                .block_on(cache.fetch_team_logo(&logo(), NOW))
                .unwrap()
                .is_some()
        );
        assert!(observe.try_recv().is_ok());
    }

    #[test]
    fn projected_team_logos_require_policy_and_keep_a_stable_cache_key() {
        let (_directory, owner, executor) = runtime();
        let (cache, mut observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        cache.set_policy(None);
        let item = candidate("generated-team.png");
        let scoreboard = TeamLogo::new(
            PROVIDER,
            item.clone(),
            TeamLogoSource::Scoreboard,
            TeamLogoObservation::Current,
        )
        .unwrap();
        let directory = TeamLogo::new(
            PROVIDER,
            item,
            TeamLogoSource::Directory,
            TeamLogoObservation::Current,
        )
        .unwrap();
        assert!(!format!("{scoreboard:?}").contains(ORIGIN));
        assert_eq!(
            executor.block_on(cache.fetch_team_logo(&scoreboard, NOW)),
            Err(FixtureError::Unsupported)
        );
        assert!(observe.try_recv().is_err());
        cache.set_policy(Some(policy("generated-review")));
        let rendered = executor
            .block_on(cache.fetch_team_logo(&scoreboard, NOW))
            .unwrap()
            .unwrap();
        assert_eq!(rendered.dimensions(), (32, 48));
        assert_eq!(cache.cached_team_logo(&directory, NOW + 1), Some(rendered));
        assert!(observe.try_recv().is_ok());
        assert!(observe.try_recv().is_err());
    }

    #[test]
    fn retained_logo_reuses_vetted_bytes_after_reopening_without_fetching_on_a_miss() {
        let item = candidate("generated-team.png");
        let current = TeamLogo::new(
            PROVIDER,
            item.clone(),
            TeamLogoSource::Scoreboard,
            TeamLogoObservation::Current,
        )
        .unwrap();
        let retained = TeamLogo::new(
            PROVIDER,
            item,
            TeamLogoSource::Scoreboard,
            TeamLogoObservation::Retained,
        )
        .unwrap();

        assert_retained_logo_cache_reuse(&current, &retained);
    }

    pub(in crate::sports) fn assert_retained_logo_cache_reuse(
        current: &TeamLogo,
        retained: &TeamLogo,
    ) {
        let (_directory, owner, executor) = runtime();
        let (cache, mut observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        cache.set_policy(ArtworkPolicy::new(
            &current.provider,
            "generated-review",
            &[ORIGIN],
        ));
        executor.block_on(async {
            assert_eq!(cache.fetch_team_logo(retained, NOW).await, Ok(None));
            assert!(observe.try_recv().is_err());

            let loaded = cache.fetch_team_logo(current, NOW).await.unwrap();
            assert!(loaded.is_some());
            assert_eq!(started(&mut observe).await.url, current.candidate.href);
            cache.set_visibility(ArtworkVisibility::Hidden);
            cache.set_visibility(ArtworkVisibility::Visible);

            assert_eq!(cache.fetch_team_logo(retained, NOW + 1).await, Ok(loaded));
            assert_eq!(
                cache.fetch_team_logo(retained, NOW + SUCCESS_TTL).await,
                Ok(None)
            );
            assert!(observe.try_recv().is_err());
        });
    }

    #[test]
    fn exact_origin_and_provider_are_required_before_opening_transport() {
        let (_directory, owner, executor) = runtime();
        let (cache, mut observe) = setup(&owner, vec![Script::Ready(Response::good())]);
        let unsupported = ArtworkCache::new(&owner, None, png_size);
        unsupported.set_policy(Some(policy("review-1")));
        unsupported.set_visibility(ArtworkVisibility::Visible);
        assert_eq!(
            executor.block_on(unsupported.fetch(PROVIDER, &candidate("arena.png"), "a", NOW)),
            Err(FixtureError::Unsupported),
        );
        let mut selected = candidate("arena.png");
        for bad in [
            "http://art.synthetic.invalid/arena.png",
            "https://art.synthetic.invalid.extra.invalid/arena.png",
            "https://art.synthetic.invalid:444/arena.png",
            "https://art.synthetic.invalid@extra.invalid/arena.png",
            "https://generated-user@art.synthetic.invalid/arena.png",
            "https://art.synthetic.invalid/arena.png#fragment",
            "https:///art.synthetic.invalid/arena.png",
            "https://127.0.0.1/arena.png",
        ] {
            selected.href = bad.into();
            assert_eq!(
                executor.block_on(cache.fetch(PROVIDER, &selected, "a", NOW)),
                Err(FixtureError::Unsupported)
            );
        }
        selected = candidate("arena.png");
        assert_eq!(
            executor.block_on(cache.fetch("another-provider", &selected, "a", NOW)),
            Err(FixtureError::Unsupported)
        );
        assert!(observe.try_recv().is_err());
        let artwork = executor
            .block_on(cache.fetch(PROVIDER, &selected, "a", NOW))
            .unwrap()
            .expect("approved raster");
        assert_eq!(artwork.dimensions(), (32, 48));
        assert_eq!(artwork.bytes(), png(32, 48));
        assert_eq!(observe.try_recv().unwrap().url, selected.href);
        assert!(ArtworkPolicy::new(PROVIDER, "review-1", &[&selected.href]).is_none());
    }

    #[test]
    fn cross_origin_responses_redirects_and_oversized_rasters_fall_back() {
        let (_directory, owner, executor) = runtime();
        let scripts = [
            Response {
                status: 302,
                ..Response::good()
            },
            Response {
                same_origin: false,
                ..Response::good()
            },
            Response {
                bytes: png(MAX_SIDE + 1, 8),
                ..Response::good()
            },
            Response {
                bytes: png(0, 12),
                ..Response::good()
            },
            Response {
                bytes: vec![0; MAX_BYTES + 1],
                ..Response::good()
            },
            Response {
                bytes: b"<svg>synthetic vector</svg>".to_vec(),
                ..Response::good()
            },
        ];
        let script_count = scripts.len();
        let (cache, mut observe) = setup(&owner, scripts.into_iter().map(Script::Ready).collect());
        for path in 0..script_count {
            let selected = candidate(&path.to_string());
            assert_eq!(
                executor.block_on(cache.fetch(PROVIDER, &selected, "revision", NOW)),
                Ok(None)
            );
            assert_eq!(observe.try_recv().unwrap().url, selected.href);
        }
        assert!(observe.try_recv().is_err());
    }

    #[test]
    fn negative_cache_expires_and_asset_revision_has_a_distinct_entry() {
        let (_directory, owner, executor) = runtime();
        let (cache, mut observe) = setup(
            &owner,
            vec![
                Script::Ready(Response {
                    status: 404,
                    ..Response::good()
                }),
                Script::Ready(Response::good()),
                Script::Ready(Response {
                    bytes: png(54, 60),
                    ..Response::good()
                }),
            ],
        );
        let selected = candidate("arena.png");
        let fetch = |revision, now| {
            executor
                .block_on(cache.fetch(PROVIDER, &selected, revision, now))
                .unwrap()
        };
        assert_eq!(fetch("a", NOW), None);
        assert_eq!(fetch("a", NOW + FAILURE_TTL - 1), None);
        assert!(observe.try_recv().is_ok());
        assert!(
            observe.try_recv().is_err(),
            "no repeat while the negative result is retained"
        );
        assert_eq!(
            fetch("a", NOW + FAILURE_TTL).map(|art| art.dimensions()),
            Some((32, 48))
        );
        assert_eq!(
            fetch("b", NOW + FAILURE_TTL).map(|art| art.dimensions()),
            Some((54, 60))
        );
        assert_eq!(
            cache.cached(PROVIDER, &selected, "a", NOW + FAILURE_TTL + SUCCESS_TTL),
            None
        );
    }

    #[test]
    fn repeated_requests_share_the_ceiling_and_hiding_retires_all_waiters() {
        let (_directory, owner, executor) = runtime();
        let (first_reply, first_held) = oneshot::channel();
        let (second_reply, second_held) = oneshot::channel();
        let (cache, mut observe) = setup(
            &owner,
            vec![Script::Held(first_held), Script::Held(second_held)],
        );
        let north = candidate("north.png");
        let next = candidate("next.png");
        let busy = candidate("busy.png");
        executor.block_on(async {
            let mut first = pin!(cache.fetch(PROVIDER, &north, "a", NOW));
            let mut waiter = pin!(cache.fetch(PROVIDER, &north, "a", NOW));
            let mut second = pin!(cache.fetch(PROVIDER, &next, "b", NOW));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, north.href);
            assert!(waiter.as_mut().poll(&mut cx).is_pending());
            assert!(second.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, next.href);
            assert_eq!(
                cache.fetch(PROVIDER, &busy, "c", NOW).await,
                Err(FixtureError::Busy)
            );
            assert!(observe.try_recv().is_err());

            cache.set_visibility(ArtworkVisibility::Hidden);
            assert_eq!(first.await, Err(FixtureError::Canceled));
            assert_eq!(waiter.await, Err(FixtureError::Canceled));
            assert_eq!(second.await, Err(FixtureError::Canceled));
            assert_eq!(
                cache.fetch(PROVIDER, &north, "a", NOW).await,
                Err(FixtureError::Canceled)
            );
        });
        drop((first_reply, second_reply));
    }

    #[test]
    fn a_new_row_can_load_after_the_last_waiter_leaves_an_active_flight() {
        let (_directory, owner, executor) = runtime();
        let (old_reply, old_held) = oneshot::channel();
        let (kept_reply, kept_held) = oneshot::channel();
        let (new_reply, new_held) = oneshot::channel();
        let (cache, mut observe) = setup(
            &owner,
            vec![
                Script::Held(old_held),
                Script::Held(kept_held),
                Script::Held(new_held),
            ],
        );
        let old = candidate("leaving.png");
        let kept = candidate("remaining.png");
        let new = candidate("arriving.png");
        executor.block_on(async {
            let mut first = Box::pin(cache.fetch(PROVIDER, &old, "a", NOW));
            let mut shared = Box::pin(cache.fetch(PROVIDER, &old, "a", NOW));
            let mut second = pin!(cache.fetch(PROVIDER, &kept, "b", NOW));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, old.href);
            assert!(shared.as_mut().poll(&mut cx).is_pending());
            assert!(second.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, kept.href);

            drop(first);
            assert!(!old_reply.is_canceled());
            assert_eq!(
                cache.fetch(PROVIDER, &new, "c", NOW).await,
                Err(FixtureError::Busy)
            );
            drop(shared);

            let mut arriving = pin!(cache.fetch(PROVIDER, &new, "c", NOW));
            assert_eq!(arriving.as_mut().poll(&mut cx), Poll::Pending);
            assert_eq!(started(&mut observe).await.url, new.href);
            assert!(old_reply.is_canceled());
            assert!(!kept_reply.is_canceled());
            new_reply.send(Response::good()).ok().unwrap();
            assert!(arriving.await.unwrap().is_some());
            kept_reply.send(Response::good()).ok().unwrap();
            assert!(second.await.unwrap().is_some());
            assert!(cache.cached(PROVIDER, &old, "a", NOW).is_none());
        });
    }

    #[test]
    fn replacing_rights_or_retiring_the_owner_purges_assets_and_rejects_late_replies() {
        let (_directory, owner, executor) = runtime();
        let (disabled_reply, disabled_held) = oneshot::channel();
        let (retired_reply, retired_held) = oneshot::channel();
        let (cache, mut observe) = setup(
            &owner,
            vec![
                Script::Ready(Response::good()),
                Script::Held(disabled_held),
                Script::Ready(Response::good()),
                Script::Held(retired_held),
            ],
        );
        let initial = candidate("first.png");
        let next = candidate("next.png");
        executor.block_on(async {
            assert!(
                cache
                    .fetch(PROVIDER, &initial, "a", NOW)
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(started(&mut observe).await.url, initial.href);
            let mut first = pin!(cache.fetch(PROVIDER, &next, "b", NOW));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, next.href);
            cache.set_policy(None);
            let _ = disabled_reply.send(Response::good());
            assert_eq!(first.await, Err(FixtureError::Canceled));
            assert_eq!(cache.cached(PROVIDER, &initial, "a", NOW), None);
            assert_eq!(cache.cached(PROVIDER, &next, "b", NOW), None);

            cache.set_policy(Some(policy("review-2")));
            assert!(
                cache
                    .fetch(PROVIDER, &initial, "a", NOW)
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(started(&mut observe).await.url, initial.href);
            let mut retired = pin!(cache.fetch(PROVIDER, &next, "b", NOW));
            assert!(retired.as_mut().poll(&mut cx).is_pending());
            assert_eq!(started(&mut observe).await.url, next.href);
            owner.store.retire();
            let _ = retired_reply.send(Response::good());
            assert_eq!(retired.await, Err(FixtureError::Canceled));
            assert_eq!(cache.cached(PROVIDER, &next, "b", NOW), None);
            assert_eq!(cache.cached(PROVIDER, &initial, "a", NOW), None);
            let locked = cache.state.lock().unwrap();
            assert!(locked.entries.is_empty() && locked.in_flight.is_empty());
        });
    }

    #[test]
    fn entry_count_and_total_retained_bytes_are_bounded() {
        let mut state = State::default();
        let data = VettedArtwork {
            bytes: Arc::from(vec![0; MAX_BYTES]),
            dimensions: (1, 1),
        };
        for n in 0..MAX_ENTRIES {
            let asset = Asset::from_candidate(&candidate(&n.to_string()), "v").unwrap();
            state.retain_result(asset, Some(data.clone()), NOW);
        }
        assert!(state.entries.iter().map(Entry::size).sum::<usize>() <= CACHE_BYTES);
        assert!(state.entries.len() < MAX_ENTRIES);
        assert!(
            state
                .cached(&Asset::from_candidate(&candidate("0"), "v").unwrap(), NOW)
                .is_none()
        );

        for n in 0..100 {
            let asset = Asset::from_candidate(&candidate(&format!("missing-{n}")), "v").unwrap();
            state.retain_result(asset, None, NOW);
        }
        assert_eq!(state.entries.len(), MAX_ENTRIES);
    }
}
