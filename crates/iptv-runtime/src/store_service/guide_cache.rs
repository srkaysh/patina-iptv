//! Shared in-memory XMLTV download cache and in-flight coalescing across
//! playlists.
//!
//! When several playlists reference the same HTTP(S) guide (EPG) URL, the
//! first playlist downloads the XMLTV payload once and subsequent playlists
//! refreshing within the freshness window (or concurrently in flight) stream
//! from the cached payload instead of downloading it again. Each playlist still
//! runs its own matching, time-shift, and storage transaction.
//!
//! Cached payloads stay strictly in memory (never written as plaintext temp
//! files on disk) and are bounded in size. A playlist that has already consumed
//! a cached entry bypasses it on its next refresh so explicit "Update the guide
//! now" requests always fetch fresh data from the server and refresh the cache
//! for other playlists.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use iptv_import::{BodyStream, Fetch, FetchError, FetchErrorKind, StreamingResponse};
use iptv_library::SourceId;
use iptv_providers::{HttpRequest, HttpResponse, Method};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::time::Instant;

/// How long a downloaded XMLTV payload remains reusable by other playlists.
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
/// Maximum size of a single cached XMLTV payload. Larger responses stream
/// directly without caching.
#[cfg(not(target_family = "wasm"))]
const MAX_ENTRY_BYTES: usize = 16 << 20;
#[cfg(target_family = "wasm")]
const MAX_ENTRY_BYTES: usize = 2 << 20;
/// Maximum total bytes across all cached XMLTV payloads.
#[cfg(not(target_family = "wasm"))]
const MAX_TOTAL_BYTES: usize = 32 << 20;
#[cfg(target_family = "wasm")]
const MAX_TOTAL_BYTES: usize = 4 << 20;
/// Maximum number of distinct guide URLs cached simultaneously.
#[cfg(not(target_family = "wasm"))]
const MAX_ENTRIES: usize = 4;
#[cfg(target_family = "wasm")]
const MAX_ENTRIES: usize = 2;
/// Chunk size when streaming back from a cached payload.
const READ_CHUNK_BYTES: usize = 64 << 10;

/// Hash-only cache key so raw URLs and credentials are never stored in cache
/// metadata or logs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey([u8; 32]);

impl CacheKey {
    fn from_request(request: &HttpRequest) -> Self {
        let mut hasher = Sha256::new();
        hash_bytes(&mut hasher, request.url.as_bytes());
        hasher.update([
            u8::from(request.same_origin_only),
            u8::from(request.preserve_gzip),
        ]);
        hasher.update((request.headers.len() as u64).to_le_bytes());
        for (name, value) in &request.headers {
            hash_bytes(&mut hasher, name.as_bytes());
            hash_bytes(&mut hasher, value.as_bytes());
        }
        Self(hasher.finalize().into())
    }
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn is_cacheable_http(request: &HttpRequest) -> bool {
    if request.method != Method::Get || request.body.is_some() {
        return false;
    }
    let lower = request.url.trim_start();
    lower.len() >= 7
        && (lower[..7].eq_ignore_ascii_case("http://")
            || (lower.len() >= 8 && lower[..8].eq_ignore_ascii_case("https://")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InFlightState {
    Running,
    Done,
    Failed,
}

struct InFlight {
    id: u64,
    owner: SourceId,
    public_only: bool,
    rx: watch::Receiver<InFlightState>,
}

struct CachedEntry {
    created_at: Instant,
    last_used: u64,
    status: u16,
    same_request_origin: bool,
    public_only: bool,
    content_length: Option<u64>,
    payload: Arc<Vec<u8>>,
    fetched_for: HashSet<SourceId>,
}

#[derive(Default)]
struct State {
    entries: HashMap<CacheKey, CachedEntry>,
    in_flight: HashMap<CacheKey, InFlight>,
    total_bytes: usize,
    seq: u64,
}

impl State {
    fn prune_expired(&mut self, now: Instant, ttl: Duration) {
        let expired: Vec<CacheKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| now.saturating_duration_since(entry.created_at) >= ttl)
            .map(|(&key, _)| key)
            .collect();
        for key in expired {
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.payload.len());
            }
        }
    }

    fn insert(&mut self, key: CacheKey, entry: CachedEntry) {
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.payload.len());
        }
        let len = entry.payload.len();
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_ENTRIES
                || self.total_bytes.saturating_add(len) > MAX_TOTAL_BYTES)
        {
            let Some((&oldest_key, _)) = self.entries.iter().min_by_key(|(_, e)| e.last_used)
            else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.payload.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.insert(key, entry);
    }

    fn remove(&mut self, key: &CacheKey) {
        if let Some(old) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.payload.len());
        }
    }
}

/// Owner-scoped in-memory cache of recently downloaded XMLTV feeds.
pub(crate) struct GuideCache {
    state: Mutex<State>,
    ttl: Duration,
}

impl Default for GuideCache {
    fn default() -> Self {
        Self::with_ttl(CACHE_TTL)
    }
}

impl GuideCache {
    pub(crate) fn with_ttl(ttl: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            ttl,
        }
    }

    /// Drops all cached payloads (for example on shutdown or backup restore).
    pub(crate) fn clear(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.entries.clear();
        state.total_bytes = 0;
    }

    /// Wraps `inner` so HTTP(S) XMLTV `fetch_stream` requests for `source`
    /// reuse fresh downloads from other playlists and coalesce concurrent
    /// downloads.
    pub(crate) fn wrap<'a, F: Fetch>(
        self: &'a Arc<Self>,
        inner: &'a F,
        source: Option<SourceId>,
    ) -> CachedGuideFetch<'a, F> {
        CachedGuideFetch {
            cache: Arc::clone(self),
            inner,
            source,
            published: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

/// [`Fetch`] adapter backed by [`GuideCache`].
pub(crate) struct CachedGuideFetch<'a, F> {
    cache: Arc<GuideCache>,
    inner: &'a F,
    source: Option<SourceId>,
    /// Keys published during this import session, keyed by URL, so feeds that
    /// fail XMLTV parsing/validation after transport EOF can be evicted.
    published: Arc<Mutex<Vec<(String, CacheKey)>>>,
}

impl<F> CachedGuideFetch<'_, F> {
    /// Evicts any entries published during this import session whose XMLTV
    /// parsing/validation failed (or all entries if the whole import failed).
    pub(crate) fn invalidate_failed(
        &self,
        guides: &[iptv_import::EpgSourceConfig],
        result: &Result<iptv_import::EpgImport, iptv_import::ImportError>,
    ) {
        let published = std::mem::take(
            &mut *self
                .published
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if published.is_empty() {
            return;
        }
        let failed_urls: Option<HashSet<&str>> = match result {
            Err(_) => None,
            Ok(epg) => {
                let mut urls = HashSet::new();
                for outcome in &epg.sources {
                    if outcome.result.is_err()
                        && let Some(cfg) = guides.iter().find(|c| c.id == outcome.id)
                    {
                        urls.insert(cfg.url.expose());
                    }
                }
                if urls.is_empty() {
                    return;
                }
                Some(urls)
            }
        };
        let mut state = self
            .cache
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (url, key) in published {
            if failed_urls
                .as_ref()
                .is_none_or(|urls| urls.contains(url.as_str()))
            {
                state.remove(&key);
            }
        }
    }
}

enum Lookup {
    Hit {
        status: u16,
        same_request_origin: bool,
        content_length: Option<u64>,
        payload: Arc<Vec<u8>>,
    },
    Wait(watch::Receiver<InFlightState>),
    Fetch(InFlightGuard),
}

struct InFlightGuard {
    cache: Arc<GuideCache>,
    key: CacheKey,
    id: u64,
    tx: Option<watch::Sender<InFlightState>>,
}

impl InFlightGuard {
    fn finish(mut self, state: InFlightState) {
        if let Some(tx) = self.tx.take() {
            let mut guard = self
                .cache
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard
                .in_flight
                .get(&self.key)
                .is_some_and(|flight| flight.id == self.id)
            {
                guard.in_flight.remove(&self.key);
            }
            let _ = tx.send(state);
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let mut guard = self
                .cache
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard
                .in_flight
                .get(&self.key)
                .is_some_and(|flight| flight.id == self.id)
            {
                guard.in_flight.remove(&self.key);
            }
            let _ = tx.send(InFlightState::Failed);
        }
    }
}

pub(crate) struct CachedBody<B>(CachedBodyInner<B>);

enum CachedBodyInner<B> {
    Passthrough(B),
    Cached {
        bytes: Arc<Vec<u8>>,
        offset: usize,
    },
    Recording {
        inner: B,
        cache: Arc<GuideCache>,
        published: Arc<Mutex<Vec<(String, CacheKey)>>>,
        url: String,
        key: CacheKey,
        source: SourceId,
        status: u16,
        same_request_origin: bool,
        public_only: bool,
        content_length: Option<u64>,
        buffer: Option<Vec<u8>>,
        guard: Option<InFlightGuard>,
    },
}

impl<B: BodyStream> BodyStream for CachedBody<B> {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, FetchError> {
        match &mut self.0 {
            CachedBodyInner::Passthrough(inner) => inner.next_chunk().await,
            CachedBodyInner::Cached { bytes, offset } => {
                if *offset >= bytes.len() {
                    return Ok(None);
                }
                let end = (*offset + READ_CHUNK_BYTES).min(bytes.len());
                let chunk = bytes[*offset..end].to_vec();
                *offset = end;
                Ok(Some(chunk))
            }
            CachedBodyInner::Recording {
                inner,
                cache,
                published,
                url,
                key,
                source,
                status,
                same_request_origin,
                public_only,
                content_length,
                buffer,
                guard,
            } => match inner.next_chunk().await {
                Ok(Some(chunk)) => {
                    if let Some(buf) = buffer.as_mut() {
                        if buf.len().saturating_add(chunk.len()) <= MAX_ENTRY_BYTES {
                            buf.extend_from_slice(&chunk);
                        } else {
                            *buffer = None;
                            if let Some(g) = guard.take() {
                                g.finish(InFlightState::Failed);
                            }
                        }
                    }
                    Ok(Some(chunk))
                }
                Ok(None) => {
                    if let Some(buf) = buffer.take() {
                        let mut fetched_for = HashSet::new();
                        fetched_for.insert(*source);
                        {
                            let mut state = cache
                                .state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let now = Instant::now();
                            state.prune_expired(now, cache.ttl);
                            state.seq = state.seq.wrapping_add(1);
                            let last_used = state.seq;
                            state.insert(
                                *key,
                                CachedEntry {
                                    created_at: now,
                                    last_used,
                                    status: *status,
                                    same_request_origin: *same_request_origin,
                                    public_only: *public_only,
                                    content_length: *content_length,
                                    payload: Arc::new(buf),
                                    fetched_for,
                                },
                            );
                        }
                        published
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((std::mem::take(url), *key));
                        if let Some(g) = guard.take() {
                            g.finish(InFlightState::Done);
                        }
                    } else if let Some(g) = guard.take() {
                        g.finish(InFlightState::Failed);
                    }
                    Ok(None)
                }
                Err(error) => {
                    *buffer = None;
                    if let Some(g) = guard.take() {
                        g.finish(InFlightState::Failed);
                    }
                    Err(error)
                }
            },
        }
    }
}

impl<F: Fetch> CachedGuideFetch<'_, F> {
    fn lookup_or_claim(&self, source: SourceId, key: CacheKey, public_only: bool) -> Lookup {
        let mut state = self
            .cache
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        state.prune_expired(now, self.cache.ttl);
        let can_reuse = state.entries.get(&key).is_some_and(|entry| {
            (!public_only || entry.public_only) && !entry.fetched_for.contains(&source)
        });
        if can_reuse {
            state.seq = state.seq.wrapping_add(1);
            let seq = state.seq;
            let entry = state.entries.get_mut(&key).expect("checked above");
            entry.last_used = seq;
            entry.fetched_for.insert(source);
            return Lookup::Hit {
                status: entry.status,
                same_request_origin: entry.same_request_origin,
                content_length: entry.content_length,
                payload: Arc::clone(&entry.payload),
            };
        }
        if let Some(flight) = state.in_flight.get(&key)
            && flight.owner != source
            && (!public_only || flight.public_only)
        {
            return Lookup::Wait(flight.rx.clone());
        }
        state.seq = state.seq.wrapping_add(1);
        let id = state.seq;
        let (tx, rx) = watch::channel(InFlightState::Running);
        let replace_flight = state
            .in_flight
            .get(&key)
            .is_none_or(|existing| public_only && !existing.public_only);
        if replace_flight {
            state.in_flight.insert(
                key,
                InFlight {
                    id,
                    owner: source,
                    public_only,
                    rx,
                },
            );
        }
        Lookup::Fetch(InFlightGuard {
            cache: Arc::clone(&self.cache),
            key,
            id,
            tx: Some(tx),
        })
    }

    async fn wait_for_inflight(
        &self,
        mut rx: watch::Receiver<InFlightState>,
        timeout: Option<Duration>,
    ) -> Result<bool, FetchError> {
        let started = self.inner.elapsed();
        loop {
            match *rx.borrow() {
                InFlightState::Done => return Ok(true),
                InFlightState::Failed => return Ok(false),
                InFlightState::Running => {}
            }
            if let Some(budget) = timeout {
                let remaining = budget.saturating_sub(self.inner.elapsed().saturating_sub(started));
                if remaining.is_zero() {
                    return Err(FetchError::new(FetchErrorKind::Deadline, ""));
                }
                let mut wait_changed = std::pin::pin!(rx.changed());
                let mut sleep = std::pin::pin!(self.inner.sleep(remaining));
                let outcome = std::future::poll_fn(|cx| {
                    if let Poll::Ready(res) = wait_changed.as_mut().poll(cx) {
                        return Poll::Ready(Ok(res.is_ok()));
                    }
                    if sleep.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Err(FetchError::new(FetchErrorKind::Deadline, "")));
                    }
                    Poll::Pending
                })
                .await?;
                if !outcome {
                    return Ok(false);
                }
            } else if rx.changed().await.is_err() {
                return Ok(false);
            }
        }
    }
}

impl<F: Fetch> Fetch for CachedGuideFetch<'_, F> {
    type Body = CachedBody<F::Body>;

    fn elapsed(&self) -> Duration {
        self.inner.elapsed()
    }

    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
        self.inner.sleep(duration)
    }

    fn fetch(
        &self,
        request: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, FetchError>> {
        self.inner.fetch(request)
    }

    async fn fetch_stream(
        &self,
        mut request: HttpRequest,
    ) -> Result<StreamingResponse<Self::Body>, FetchError> {
        let Some(source) = self.source else {
            let response = self.inner.fetch_stream(request).await?;
            return Ok(StreamingResponse {
                status: response.status,
                same_request_origin: response.same_request_origin,
                content_length: response.content_length,
                body: CachedBody(CachedBodyInner::Passthrough(response.body)),
            });
        };
        if !is_cacheable_http(&request) {
            let response = self.inner.fetch_stream(request).await?;
            return Ok(StreamingResponse {
                status: response.status,
                same_request_origin: response.same_request_origin,
                content_length: response.content_length,
                body: CachedBody(CachedBodyInner::Passthrough(response.body)),
            });
        }
        let key = CacheKey::from_request(&request);
        let public_only = request.public_only;
        let url = request.url.clone();
        let started = self.inner.elapsed();
        let initial_timeout = request.timeout;
        let guard = loop {
            match self.lookup_or_claim(source, key, public_only) {
                Lookup::Hit {
                    status,
                    same_request_origin,
                    content_length,
                    payload,
                } => {
                    return Ok(StreamingResponse {
                        status,
                        same_request_origin,
                        content_length,
                        body: CachedBody(CachedBodyInner::Cached {
                            bytes: payload,
                            offset: 0,
                        }),
                    });
                }
                Lookup::Wait(rx) => {
                    let remaining = initial_timeout.map(|budget| {
                        budget.saturating_sub(self.inner.elapsed().saturating_sub(started))
                    });
                    let _ = self.wait_for_inflight(rx, remaining).await?;
                }
                Lookup::Fetch(guard) => break guard,
            }
        };
        if let Some(budget) = initial_timeout {
            let remaining = budget.saturating_sub(self.inner.elapsed().saturating_sub(started));
            if remaining.is_zero() {
                guard.finish(InFlightState::Failed);
                return Err(FetchError::new(FetchErrorKind::Deadline, ""));
            }
            request.timeout = Some(remaining);
        }
        let response = self.inner.fetch_stream(request).await?;
        if !response.is_success() {
            guard.finish(InFlightState::Failed);
            return Ok(StreamingResponse {
                status: response.status,
                same_request_origin: response.same_request_origin,
                content_length: response.content_length,
                body: CachedBody(CachedBodyInner::Passthrough(response.body)),
            });
        }
        let body = CachedBody(CachedBodyInner::Recording {
            inner: response.body,
            cache: Arc::clone(&self.cache),
            published: Arc::clone(&self.published),
            url,
            key,
            source,
            status: response.status,
            same_request_origin: response.same_request_origin,
            public_only,
            content_length: response.content_length,
            buffer: Some(Vec::new()),
            guard: Some(guard),
        });
        Ok(StreamingResponse {
            status: response.status,
            same_request_origin: response.same_request_origin,
            content_length: response.content_length,
            body,
        })
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use iptv_epg::FeedId;
    use iptv_import::{EpgImport, EpgSourceConfig, EpgSourceOutcome, ImportError, MemoryBody};
    use iptv_providers::SecretUrl;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingFetch {
        calls: AtomicUsize,
        body: Mutex<Vec<u8>>,
        status: Mutex<u16>,
    }

    impl CountingFetch {
        fn new(body: &[u8]) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                body: Mutex::new(body.to_vec()),
                status: Mutex::new(200),
            }
        }
    }

    impl Fetch for CountingFetch {
        type Body = MemoryBody;

        async fn fetch(&self, _request: HttpRequest) -> Result<HttpResponse, FetchError> {
            unreachable!("guide downloads use fetch_stream")
        }

        async fn fetch_stream(
            &self,
            _request: HttpRequest,
        ) -> Result<StreamingResponse<Self::Body>, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let bytes = self.body.lock().unwrap().clone();
            let status = *self.status.lock().unwrap();
            Ok(StreamingResponse {
                status,
                same_request_origin: true,
                content_length: Some(bytes.len() as u64),
                body: MemoryBody::new(&bytes, 16),
            })
        }
    }

    async fn read_all<B: BodyStream>(mut body: B) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(chunk) = body.next_chunk().await.unwrap() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[tokio::test]
    async fn second_playlist_reuses_first_playlists_download_while_same_playlist_refreshes_fresh() {
        let cache = Arc::new(GuideCache::default());
        let net = CountingFetch::new(b"<tv>v1</tv>");
        let req = || HttpRequest::get("http://guide.example.test/shared.xml");

        // Playlist 1 downloads from network.
        let r1 = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r1.body).await, b"<tv>v1</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);

        // Playlist 2 reuses the cached payload without a network request.
        let r2 = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r2.body).await, b"<tv>v1</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);

        // Playlist 1 refreshing again fetches fresh data and updates the cache.
        *net.body.lock().unwrap() = b"<tv>v2</tv>".to_vec();
        let r1_again = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r1_again.body).await, b"<tv>v2</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);

        // Playlist 2 now gets the updated v2 payload without another network hit.
        let r2_again = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r2_again.body).await, b"<tv>v2</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn provider_guide_download_is_reused_by_user_reused_source_despite_picked_file_flag() {
        let cache = Arc::new(GuideCache::default());
        let net = CountingFetch::new(b"<tv>provider</tv>");

        // Provider guide: public_only = true, picked_file = false.
        let mut provider_req = HttpRequest::get("https://guide.example.test/provider.xml");
        provider_req.public_only = true;
        provider_req.picked_file = false;
        let r1 = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(provider_req)
            .await
            .unwrap();
        assert_eq!(read_all(r1.body).await, b"<tv>provider</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);

        // Reused guide on Playlist 2: public_only = false, picked_file = true.
        let mut reused_req = HttpRequest::get("https://guide.example.test/provider.xml");
        reused_req.public_only = false;
        reused_req.picked_file = true;
        let r2 = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(reused_req)
            .await
            .unwrap();
        assert_eq!(read_all(r2.body).await, b"<tv>provider</tv>");
        assert_eq!(
            net.calls.load(Ordering::SeqCst),
            1,
            "reusing a provider HTTP(S) guide must share the cached download"
        );
    }

    #[tokio::test]
    async fn public_only_request_never_reuses_non_public_cache_entry() {
        let cache = Arc::new(GuideCache::default());
        let net = CountingFetch::new(b"<tv>private</tv>");

        let mut user_req = HttpRequest::get("http://guide.example.test/shared.xml");
        user_req.public_only = false;
        let r1 = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(user_req)
            .await
            .unwrap();
        assert_eq!(read_all(r1.body).await, b"<tv>private</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);

        let mut provider_req = HttpRequest::get("http://guide.example.test/shared.xml");
        provider_req.public_only = true;
        let r2 = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(provider_req)
            .await
            .unwrap();
        assert_eq!(read_all(r2.body).await, b"<tv>private</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn error_responses_incomplete_streams_file_urls_and_invalidated_feeds_are_not_reused() {
        let cache = Arc::new(GuideCache::default());
        let net = CountingFetch::new(b"error");
        *net.status.lock().unwrap() = 500;
        let req = || HttpRequest::get("http://guide.example.test/fail.xml");

        let r1 = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(r1.status, 500);
        drop(r1);

        *net.status.lock().unwrap() = 200;
        *net.body.lock().unwrap() = b"<tv>ok</tv>".to_vec();
        // Drop before reading EOF: must not cache partial stream.
        let r2 = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(req())
            .await
            .unwrap();
        drop(r2);
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);

        // Local file URLs always pass through uncached.
        let file_req = || HttpRequest::get("file:///synthetic/guide.xml");
        let f1 = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(file_req())
            .await
            .unwrap();
        assert_eq!(read_all(f1.body).await, b"<tv>ok</tv>");
        let f2 = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(file_req())
            .await
            .unwrap();
        assert_eq!(read_all(f2.body).await, b"<tv>ok</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 4);

        // Invalidate after parse failure: subsequent playlist must re-fetch.
        let wrapper = cache.wrap(&net, Some(SourceId(3)));
        let r3 = wrapper.fetch_stream(req()).await.unwrap();
        assert_eq!(read_all(r3.body).await, b"<tv>ok</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 5);
        let cfg = EpgSourceConfig::new(
            FeedId(1),
            SecretUrl::new("http://guide.example.test/fail.xml"),
        );
        let failed = Ok(EpgImport {
            sources: vec![EpgSourceOutcome {
                id: FeedId(1),
                result: Err(ImportError::Empty {
                    step: iptv_import::Step::Guide(FeedId(1)),
                }),
            }],
            ..Default::default()
        });
        wrapper.invalidate_failed(&[cfg], &failed);
        let r4 = cache
            .wrap(&net, Some(SourceId(4)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r4.body).await, b"<tv>ok</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn ttl_expiry_lru_eviction_clear_and_header_isolation() {
        // TTL = 0 expires immediately.
        let zero_ttl = Arc::new(GuideCache::with_ttl(Duration::ZERO));
        let net = CountingFetch::new(b"<tv>ttl</tv>");
        let req = || HttpRequest::get("http://guide.example.test/ttl.xml");
        let r1 = zero_ttl
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r1.body).await, b"<tv>ttl</tv>");
        let r2 = zero_ttl
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(req())
            .await
            .unwrap();
        assert_eq!(read_all(r2.body).await, b"<tv>ttl</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 2);

        // Header isolation + clear + LRU eviction beyond MAX_ENTRIES.
        let cache = Arc::new(GuideCache::default());
        let net = CountingFetch::new(b"<tv>h</tv>");
        let mut h1 = HttpRequest::get("http://guide.example.test/h.xml");
        h1.headers.push(("User-Agent".into(), "AgentA".into()));
        let mut h2 = HttpRequest::get("http://guide.example.test/h.xml");
        h2.headers.push(("User-Agent".into(), "AgentB".into()));
        let a = cache
            .wrap(&net, Some(SourceId(1)))
            .fetch_stream(h1)
            .await
            .unwrap();
        assert_eq!(read_all(a.body).await, b"<tv>h</tv>");
        let b = cache
            .wrap(&net, Some(SourceId(2)))
            .fetch_stream(h2)
            .await
            .unwrap();
        assert_eq!(read_all(b.body).await, b"<tv>h</tv>");
        assert_eq!(
            net.calls.load(Ordering::SeqCst),
            2,
            "different headers must not collide"
        );

        cache.clear();
        let mut h1_again = HttpRequest::get("http://guide.example.test/h.xml");
        h1_again
            .headers
            .push(("User-Agent".into(), "AgentA".into()));
        let c = cache
            .wrap(&net, Some(SourceId(3)))
            .fetch_stream(h1_again)
            .await
            .unwrap();
        assert_eq!(read_all(c.body).await, b"<tv>h</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 3);

        // Fill MAX_ENTRIES + 1 distinct URLs and verify oldest is evicted.
        let lru = Arc::new(GuideCache::default());
        let lru_net = CountingFetch::new(b"<tv>lru</tv>");
        for i in 0..=MAX_ENTRIES {
            let r = lru
                .wrap(&lru_net, Some(SourceId(1)))
                .fetch_stream(HttpRequest::get(format!(
                    "http://guide.example.test/lru-{i}.xml"
                )))
                .await
                .unwrap();
            assert_eq!(read_all(r.body).await, b"<tv>lru</tv>");
        }
        assert_eq!(lru_net.calls.load(Ordering::SeqCst), MAX_ENTRIES + 1);
        // Entry 0 was evicted, so Playlist 2 must re-fetch it; latest entry hits cache.
        let latest = lru
            .wrap(&lru_net, Some(SourceId(2)))
            .fetch_stream(HttpRequest::get(format!(
                "http://guide.example.test/lru-{MAX_ENTRIES}.xml"
            )))
            .await
            .unwrap();
        assert_eq!(read_all(latest.body).await, b"<tv>lru</tv>");
        assert_eq!(lru_net.calls.load(Ordering::SeqCst), MAX_ENTRIES + 1);
        let evicted = lru
            .wrap(&lru_net, Some(SourceId(2)))
            .fetch_stream(HttpRequest::get("http://guide.example.test/lru-0.xml"))
            .await
            .unwrap();
        assert_eq!(read_all(evicted.body).await, b"<tv>lru</tv>");
        assert_eq!(lru_net.calls.load(Ordering::SeqCst), MAX_ENTRIES + 2);
    }

    struct GatedBody {
        chunks: Vec<Vec<u8>>,
        gate: watch::Receiver<bool>,
        fail: bool,
    }

    impl BodyStream for GatedBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, FetchError> {
            while !*self.gate.borrow() {
                if self.gate.changed().await.is_err() {
                    break;
                }
            }
            if self.fail {
                return Err(FetchError::new(FetchErrorKind::Body, ""));
            }
            if self.chunks.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.chunks.remove(0)))
            }
        }
    }

    struct GatedFetch {
        calls: AtomicUsize,
        gate: watch::Receiver<bool>,
        fail_first: bool,
    }

    impl Fetch for GatedFetch {
        type Body = GatedBody;

        async fn sleep(&self, duration: Duration) {
            tokio::time::sleep(duration).await;
        }

        async fn fetch(&self, _request: HttpRequest) -> Result<HttpResponse, FetchError> {
            unreachable!()
        }

        async fn fetch_stream(
            &self,
            _request: HttpRequest,
        ) -> Result<StreamingResponse<Self::Body>, FetchError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(StreamingResponse {
                status: 200,
                same_request_origin: true,
                content_length: Some(15),
                body: GatedBody {
                    chunks: vec![b"<tv>shared</tv>".to_vec()],
                    gate: self.gate.clone(),
                    fail: self.fail_first && call == 0,
                },
            })
        }
    }

    #[tokio::test]
    async fn concurrent_playlists_coalesce_in_flight_and_fail_over_on_leader_error() {
        // Happy path: Playlist 2 waits on Playlist 1's in-flight download (1 network call).
        let (tx, rx) = watch::channel(false);
        let cache = Arc::new(GuideCache::default());
        let net = Arc::new(GatedFetch {
            calls: AtomicUsize::new(0),
            gate: rx,
            fail_first: false,
        });
        let c1 = Arc::clone(&cache);
        let n1 = Arc::clone(&net);
        let leader = tokio::spawn(async move {
            let r = c1
                .wrap(&*n1, Some(SourceId(1)))
                .fetch_stream(HttpRequest::get("http://guide.example.test/live.xml"))
                .await
                .unwrap();
            read_all(r.body).await
        });
        // Wait until leader has registered the in-flight request.
        while net.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let c2 = Arc::clone(&cache);
        let n2 = Arc::clone(&net);
        let follower = tokio::spawn(async move {
            let r = c2
                .wrap(&*n2, Some(SourceId(2)))
                .fetch_stream(HttpRequest::get("http://guide.example.test/live.xml"))
                .await
                .unwrap();
            read_all(r.body).await
        });
        tokio::task::yield_now().await;
        let _ = tx.send(true);
        assert_eq!(leader.await.unwrap(), b"<tv>shared</tv>");
        assert_eq!(follower.await.unwrap(), b"<tv>shared</tv>");
        assert_eq!(net.calls.load(Ordering::SeqCst), 1);

        // Failure failover: leader fails mid-stream, follower wakes up and fetches cleanly.
        let (tx2, rx2) = watch::channel(false);
        let cache2 = Arc::new(GuideCache::default());
        let net2 = Arc::new(GatedFetch {
            calls: AtomicUsize::new(0),
            gate: rx2,
            fail_first: true,
        });
        let c1 = Arc::clone(&cache2);
        let n1 = Arc::clone(&net2);
        let leader = tokio::spawn(async move {
            let mut r = c1
                .wrap(&*n1, Some(SourceId(1)))
                .fetch_stream(HttpRequest::get("http://guide.example.test/failover.xml"))
                .await
                .unwrap();
            r.body.next_chunk().await
        });
        while net2.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let c2 = Arc::clone(&cache2);
        let n2 = Arc::clone(&net2);
        let follower = tokio::spawn(async move {
            let r = c2
                .wrap(&*n2, Some(SourceId(2)))
                .fetch_stream(HttpRequest::get("http://guide.example.test/failover.xml"))
                .await
                .unwrap();
            read_all(r.body).await
        });
        tokio::task::yield_now().await;
        let _ = tx2.send(true);
        assert!(leader.await.unwrap().is_err());
        assert_eq!(follower.await.unwrap(), b"<tv>shared</tv>");
        assert_eq!(net2.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn follower_respects_request_timeout_while_waiting_on_stalled_leader() {
        let (_tx, rx) = watch::channel(false);
        let cache = Arc::new(GuideCache::default());
        let net = Arc::new(GatedFetch {
            calls: AtomicUsize::new(0),
            gate: rx,
            fail_first: false,
        });
        let c1 = Arc::clone(&cache);
        let n1 = Arc::clone(&net);
        let leader = tokio::spawn(async move {
            let r = c1
                .wrap(&*n1, Some(SourceId(1)))
                .fetch_stream(HttpRequest::get("http://guide.example.test/stalled.xml"))
                .await
                .unwrap();
            read_all(r.body).await
        });
        while net.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let mut req = HttpRequest::get("http://guide.example.test/stalled.xml");
        req.timeout = Some(Duration::from_millis(20));
        let err = cache
            .wrap(&*net, Some(SourceId(2)))
            .fetch_stream(req)
            .await
            .unwrap_err();
        assert_eq!(err.kind, FetchErrorKind::Deadline);
        leader.abort();
    }
}
