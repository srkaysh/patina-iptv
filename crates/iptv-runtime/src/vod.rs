//! On-demand catalog and playback. Credentials and ephemeral provider links stay here.
mod emby;
#[cfg(all(test, feature = "native"))]
mod recovery_tests;
mod source;
use crate::model::{VodListPage as ListPage, VodListQuery as ListQuery};
use crate::{Error, Runtime};
use iptv_core::{
    playback::PlaySource,
    vod::{
        Card, Category, Details, DiscoveryPage, DiscoveryQuery, Episode, Key, Kind, Progress,
        Query, Shelf, Source,
    },
};
use iptv_import::CancelToken;
use iptv_library::SourceId;
use iptv_providers::{
    emby::StreamPreference,
    model::{SourceConfig, StreamLocator},
    xtream::XtreamClient,
};
use std::{
    collections::BTreeMap,
    future::{Future, poll_fn},
    pin::pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};
use tokio::sync::watch;

#[derive(Clone)]
struct Entry {
    incarnation: String,
    config: SourceConfig,
    locator: StreamLocator,
    parent: Option<Key>,
    episode: Option<u32>,
}

// The locator cache is bounded. Only a successful refresh of this series
// can withdraw an in-flight episode. Evicting cached links is harmless.
struct PendingEpisode {
    series: Key,
    incarnation: String,
    key: Key,
    removed: AtomicBool,
}

#[cfg(test)]
type PlaybackCompletion = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[derive(Clone)]
struct PendingProgress {
    saved: watch::Receiver<()>,
    queued: Arc<AtomicBool>,
}

#[derive(Default)]
struct ProgressWrites {
    // FIFO completion of the latest save also fences all earlier positions.
    latest: Option<PendingProgress>,
    by_key: BTreeMap<Key, watch::Receiver<()>>,
}

type CatalogResult = (Vec<Card>, bool, Vec<Source>, Vec<Category>);

#[derive(Default)]
pub(crate) struct State {
    entries: Mutex<BTreeMap<Key, Entry>>,
    // Only full details reads publish episode locators. Keep an identity for
    // each in-flight series so a slow reply cannot restore a removed episode.
    series_reads: Mutex<BTreeMap<Key, Weak<()>>>,
    pending_episodes: Mutex<Vec<Weak<PendingEpisode>>>,
    sessions: Mutex<BTreeMap<i64, (SourceConfig, iptv_providers::stalker::StalkerSession)>>,
    /// The discovery read in progress: one shelf is shown at a time, so a
    /// newer read, a closed shelf or a closed application cancels it.
    discovery: Mutex<Option<CancelToken>>,
    progress_writes: Mutex<ProgressWrites>,
    emby_sessions: emby::Sessions,
    #[cfg(test)]
    playback_completion: Mutex<Option<PlaybackCompletion>>,
}
impl State {
    fn begin_series_read(&self, series: &Key) -> Arc<()> {
        let read = Arc::new(());
        let mut reads = self.series_reads.lock().expect("series reads poisoned");
        reads.retain(|_, pending| pending.strong_count() != 0);
        reads.insert(series.clone(), Arc::downgrade(&read));
        read
    }

    fn track_episode(&self, key: &Key, entry: &Entry) -> Option<Arc<PendingEpisode>> {
        let pending = Arc::new(PendingEpisode {
            series: entry.parent.clone()?,
            incarnation: entry.incarnation.clone(),
            key: key.clone(),
            removed: AtomicBool::new(false),
        });
        let mut episodes = self
            .pending_episodes
            .lock()
            .expect("pending episodes poisoned");
        episodes.retain(|episode| episode.strong_count() != 0);
        episodes.push(Arc::downgrade(&pending));
        Some(pending)
    }

    fn accept_series(&self, read: Arc<()>, details: &Details) -> Result<(), Error> {
        let series = &details.item.key;
        let mut reads = self.series_reads.lock().expect("series reads poisoned");
        if !reads
            .get(series)
            .is_some_and(|pending| pending.ptr_eq(&Arc::downgrade(&read)))
        {
            return Err(unavailable());
        }
        reads.remove(series);
        drop(reads);
        let episodes = self
            .pending_episodes
            .lock()
            .expect("pending episodes poisoned");
        for pending in episodes.iter().filter_map(Weak::upgrade) {
            if pending.series == *series
                && (pending.incarnation != details.incarnation
                    || !details
                        .episodes
                        .iter()
                        .any(|episode| episode.key == pending.key))
            {
                pending.removed.store(true, Ordering::Release);
            }
        }
        Ok(())
    }

    async fn wait_for_progress(
        &self,
        key: Option<&Key>,
        cancel: Option<&CancelToken>,
    ) -> Result<(), Error> {
        let pending = {
            let writes = self
                .progress_writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match key {
                Some(key) => writes.by_key.get(key),
                None => writes.latest.as_ref().map(|latest| &latest.saved),
            }
            .filter(|saved| saved.has_changed().is_ok())
            .cloned()
        };
        let Some(mut pending) = pending else {
            return Ok(());
        };
        // The writer drops the sender whether the save commits or fails.
        let Some(cancel) = cancel else {
            let _ = pending.changed().await;
            return Ok(());
        };
        let mut saved = pin!(pending.changed());
        let mut canceled = pin!(cancel.canceled());
        poll_fn(|cx| {
            if canceled.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(unavailable()));
            }
            saved.as_mut().poll(cx).map(|_| Ok(()))
        })
        .await
    }

    /// A token for a new discovery read, canceling the one before.
    fn begin_discovery(&self) -> iptv_import::CancelToken {
        let token = iptv_import::CancelToken::new();
        if let Some(previous) = self
            .discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(token.clone())
        {
            previous.cancel();
        }
        token
    }
    pub(crate) fn cancel_discovery(&self) {
        if let Some(token) = self
            .discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            token.cancel();
        }
    }
}
pub use iptv_core::vod::Playing;
fn session_matches(
    config: &SourceConfig,
    session: &iptv_providers::stalker::StalkerSession,
) -> bool {
    let SourceConfig::Stalker(credentials) = config else {
        return false;
    };
    iptv_providers::stalker::endpoint_candidates(&credentials.portal_url).is_ok_and(|endpoints| {
        endpoints.iter().any(|endpoint| {
            iptv_providers::stalker::StalkerPortal::from_credentials(
                credentials,
                endpoint,
                session.portal().mode(),
            )
            .is_ok_and(|expected| expected == *session.portal())
        })
    })
}
const PLAYLIST_CHANGED: &str = "Playlist changed";

fn details_failure(
    error: Error,
    attempted: Option<String>,
) -> (Error, iptv_core::vod::DetailsRecovery) {
    use iptv_core::vod::DetailsRecovery;

    let recovery =
        if error.source_not_found() || error.unavailable_reason() == Some(PLAYLIST_CHANGED) {
            DetailsRecovery::PlaylistChanged
        } else {
            attempted.map_or(DetailsRecovery::SelectAgain, DetailsRecovery::Retry)
        };
    (error, recovery)
}

fn unavailable() -> Error {
    Error::unavailable("On-demand content unavailable; refresh the playlist and try again")
}

impl Runtime {
    fn vod_context(
        &self,
        source: i64,
    ) -> Option<std::rc::Rc<iptv_guide::playback::PlaybackContext>> {
        self.catalog
            .schedule_parts()
            .borrow()
            .get(&SourceId(source))
            .and_then(|s| s.shared_playback())
            .or_else(|| {
                self.catalog
                    .single_schedule()
                    .borrow()
                    .as_ref()
                    .filter(|s| s.source.0 == source)
                    .and_then(|s| s.schedule.shared_playback())
            })
    }
    fn vod_session(
        &self,
        source: i64,
        config: &SourceConfig,
    ) -> Option<iptv_providers::stalker::StalkerSession> {
        self.vod_context(source)
            .and_then(|c| c.stalker_session())
            .filter(|session| session_matches(config, session))
            .or_else(|| {
                self.vod
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&source)
                    .filter(|(c, _)| c == config)
                    .map(|(_, s)| s.clone())
            })
    }
    fn vod_update_session(&self, source: i64) {
        if let Some(context) = self.vod_context(source)
            && let Some((config, session)) = self
                .vod
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&source)
            && context
                .stalker_session()
                .is_some_and(|current| session_matches(config, &current))
        {
            context.update_stalker_session(session.clone());
        }
    }
    pub async fn vod_catalog(&self, query: Query, offset: u32) -> Result<CatalogResult, Error> {
        self.vod_catalog_pages(query, offset, 1, true).await
    }

    /// The catalog from its top, a page at a time until it holds at
    /// least `through` titles (or ends), with its filter choices. A list
    /// read again after the player (its progress changed) keeps the titles
    /// the viewer had loaded, so its focused title is found again by
    /// identity however many pages down it was. The pages come from one
    /// read snapshot, so a write between them cannot shift a title out.
    pub async fn vod_catalog_through(
        &self,
        query: Query,
        through: u32,
    ) -> Result<CatalogResult, Error> {
        self.vod_catalog_pages(query, 0, through.max(1), true).await
    }

    async fn vod_catalog_pages(
        &self,
        query: Query,
        offset: u32,
        at_least: u32,
        await_progress: bool,
    ) -> Result<CatalogResult, Error> {
        if await_progress && query.continue_watching {
            self.vod.wait_for_progress(None, None).await?;
        }
        let mut result = self
            .services()
            .vod()
            .catalog_pages(query, offset, at_least)
            .await?;
        self.vod_redact_protected(&mut result.0).await?;
        Ok(result)
    }

    /// A Continue Watching save still queued behind writer work. The
    /// browser can render a committed snapshot while it waits for this save.
    pub fn vod_queued_progress(
        &self,
        query: &ListQuery,
    ) -> Option<impl Future<Output = ()> + use<>> {
        if !query.continues_watching() {
            return None;
        }
        let mut saved = self
            .vod
            .progress_writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .latest
            .as_ref()
            .filter(|latest| {
                latest.queued.load(Ordering::Relaxed) && latest.saved.has_changed().is_ok()
            })?
            .saved
            .clone();
        Some(async move {
            let _ = saved.changed().await;
        })
    }

    /// Read a catalog or shelf page independently of queued saves when
    /// `await_progress` is false. The caller can then refresh after the save.
    pub async fn vod_list(
        &self,
        request: ListQuery,
        await_progress: bool,
    ) -> Result<ListPage, Error> {
        let page = match request {
            ListQuery::Catalog {
                query,
                offset,
                at_least,
            } => {
                let (cards, more, sources, categories) = self
                    .vod_catalog_pages(query, offset, at_least.max(1), await_progress)
                    .await?;
                return Ok(ListPage {
                    page: DiscoveryPage {
                        cards,
                        more,
                        start: offset,
                    },
                    filters: Some((sources, categories)),
                });
            }
            ListQuery::Discovery(query) => {
                self.vod_discovery_with_progress(query, await_progress)
                    .await?
            }
            ListQuery::Around { shelf, key } => {
                self.vod_discovery_around_with_progress(shelf, key, await_progress)
                    .await?
            }
            ListQuery::DiscoveryWindow {
                shelf,
                anchor,
                start,
                loaded,
            } => {
                let cancel = self.vod.begin_discovery();
                if await_progress && shelf == Shelf::ContinueWatching {
                    self.vod.wait_for_progress(None, Some(&cancel)).await?;
                }
                let mut page = self
                    .services()
                    .vod()
                    .discovery_window(shelf, anchor, start, loaded, cancel)
                    .await?;
                self.vod_redact_protected(&mut page.cards).await?;
                page
            }
        };
        Ok(ListPage {
            page,
            filters: None,
        })
    }

    /// One bounded page of a cross-source discovery shelf (Continue
    /// watching, Recently added). The page size is clamped by the store.
    ///
    /// Continue watching follows the progress records and Recently added
    /// sorts the enabled library. Both use the query-only analysis lane:
    /// even a large watch history cannot queue guide reads behind a sort.
    /// A newer discovery read, [`Runtime::vod_discovery_cancel`] (the shelf
    /// closed) or closing the application cancels a read still running.
    ///
    /// Protected titles keep their identity and name, as in the catalog,
    /// but lose poster and plot until unlocked; opening or playing one goes
    /// through [`Runtime::vod_details`] and [`Runtime::vod_play`], which
    /// check the parental lock, the source's current incarnation and policy,
    /// and resolve a fresh provider link. No playback URL is part of a card.
    pub fn vod_discovery(
        &self,
        query: iptv_core::vod::DiscoveryQuery,
    ) -> impl std::future::Future<Output = Result<iptv_core::vod::DiscoveryPage, Error>> + '_ {
        self.vod_discovery_with_progress(query, true)
    }

    fn vod_discovery_with_progress(
        &self,
        query: DiscoveryQuery,
        await_progress: bool,
    ) -> impl Future<Output = Result<DiscoveryPage, Error>> + '_ {
        let token = self.vod.begin_discovery();
        let services = self.services();
        async move {
            if await_progress && query.shelf == Shelf::ContinueWatching {
                self.vod.wait_for_progress(None, Some(&token)).await?;
            }
            let mut page = services.vod().discovery(query, token).await?;
            self.vod_redact_protected(&mut page.cards).await?;
            Ok(page)
        }
    }
    /// The bounded page of `shelf` holding `key` at its current place, or
    /// the first page when the shelf no longer lists it
    /// ([`iptv_core::vod::DiscoveryQuery::around`]). A reopened shelf
    /// focuses its title again by identity this way, however deep it is.
    /// The place and the page come from one read transaction on the
    /// analysis lane, canceled like the shelf's other pages; a failure is
    /// reported, never mistaken for a title that has gone.
    pub fn vod_discovery_around(
        &self,
        shelf: iptv_core::vod::Shelf,
        key: Key,
    ) -> impl std::future::Future<Output = Result<iptv_core::vod::DiscoveryPage, Error>> + '_ {
        self.vod_discovery_around_with_progress(shelf, key, true)
    }

    fn vod_discovery_around_with_progress(
        &self,
        shelf: Shelf,
        key: Key,
        await_progress: bool,
    ) -> impl Future<Output = Result<DiscoveryPage, Error>> + '_ {
        let token = self.vod.begin_discovery();
        let services = self.services();
        async move {
            if await_progress && shelf == Shelf::ContinueWatching {
                self.vod.wait_for_progress(None, Some(&token)).await?;
            }
            let mut page = services.vod().discovery_around(shelf, key, token).await?;
            self.vod_redact_protected(&mut page.cards).await?;
            Ok(page)
        }
    }
    /// Whether playlist `source` is still the incarnation `incarnation` (an
    /// opaque value from [`Details::incarnation`]): false once it was
    /// deleted and added again under the same id, or its provider settings
    /// were edited. A retried playback checks this before contacting the
    /// provider, so a stale failure is never rebound to another playlist.
    /// A storage failure leaves the identity unknown and is reported separately.
    pub async fn vod_is_incarnation(
        &self,
        source: i64,
        incarnation: String,
    ) -> Result<bool, Error> {
        Ok(self
            .services()
            .read(move |s| match s.source_incarnation(SourceId(source)) {
                Ok(current) => Ok(current == incarnation),
                Err(iptv_store_sqlite::StoreError::SourceNotFound(_)) => Ok(false),
                Err(error) => Err(error),
            })
            .await?)
    }
    /// The shelf closed: stop its discovery read if one is still running.
    pub fn vod_discovery_cancel(&self) {
        self.vod.cancel_discovery();
    }
    /// Removes poster and plot from every card the parental policy hides
    /// now (its own block or a protected category or source).
    async fn vod_redact_protected(&self, cards: &mut [Card]) -> Result<(), Error> {
        self.parental_refresh_targets(cards.iter().map(|card| target(&card.key)).collect())
            .await
            .map_err(|_| unavailable())?;
        for card in cards.iter_mut() {
            if !self.parental_allowed(&target(&card.key)) {
                card.plot = None;
                card.poster = None;
            }
        }
        Ok(())
    }
    pub async fn vod_details(&self, key: Key) -> Result<Details, Error> {
        self.vod_details_for(key, None, true, CancelToken::new(), None)
            .await
    }

    /// Open Details with recovery tied to the attempted source. The displayed
    /// library supplies fallback evidence before authorization and the store read.
    /// Without a published identity, capture it before any other asynchronous
    /// work. A Retry always supplies its original identity for the credential
    /// snapshot to validate.
    pub async fn vod_details_attempt(
        &self,
        key: Key,
        expected: Option<String>,
    ) -> Result<Details, (Error, iptv_core::vod::DetailsRecovery)> {
        let mut attempted = expected
            .clone()
            .or_else(|| self.playlist_incarnation(SourceId(key.source)));
        self.vod_details_for(
            key,
            expected,
            true,
            CancelToken::new(),
            Some(&mut attempted),
        )
        .await
        .map_err(|error| details_failure(error, attempted))
    }
    /// Focused-poster metadata uses the same parental/source checks, without
    /// registering playback locators or displacing an active title's cache.
    pub async fn vod_preview(
        &self,
        key: Key,
        cancel: iptv_import::CancelToken,
    ) -> Result<Details, Error> {
        self.vod_details_for(key, None, false, cancel, None).await
    }
    /// Retry remains bound to the playlist whose original details failed.
    /// Check its incarnation in the same snapshot that captures credentials,
    /// before any provider request; a replacement cannot inherit this action.
    pub async fn vod_retry_details(&self, key: Key, incarnation: String) -> Result<Details, Error> {
        self.vod_details_for(key, Some(incarnation), true, CancelToken::new(), None)
            .await
    }
    async fn vod_details_for(
        &self,
        key: Key,
        mut expected: Option<String>,
        retain_playback: bool,
        cancel: CancelToken,
        mut attempted: Option<&mut Option<String>>,
    ) -> Result<Details, Error> {
        if cancel.is_canceled() {
            return Err(unavailable());
        }
        let series_read =
            (retain_playback && key.kind == Kind::Series).then(|| self.vod.begin_series_read(&key));
        // Reserve the series before the cold identity lookup can yield, so
        // an older request cannot register after a newer one.
        if let Some(captured) = attempted.as_deref_mut()
            && captured.is_none()
        {
            let source = SourceId(key.source);
            let identity = self
                .services()
                .read(move |store| store.source_incarnation(source))
                .await?;
            expected = Some(identity.clone());
            *captured = Some(identity);
        }
        self.parental_check(&target(&key))
            .await
            .map_err(|_| unavailable())?;
        if retain_playback {
            self.vod
                .wait_for_progress(Some(&key), Some(&cancel))
                .await?;
        }
        let services = self.services();
        let lookup = key.clone();
        let capture = attempted.is_some();
        let (identified, snapshot) = services
            .read(move |s| {
                // Retain identity if a later read in this transaction fails.
                // Keep the actual read result intact so a failed snapshot rolls back.
                let mut identified = None;
                let snapshot = s.vod_read_snapshot(|s| {
                    let incarnation = s.source_incarnation(SourceId(lookup.source))?;
                    if expected.as_ref().is_some_and(|value| *value != incarnation) {
                        return Err(iptv_store_sqlite::StoreError::Unavailable(PLAYLIST_CHANGED));
                    }
                    if capture {
                        identified = Some(incarnation.clone());
                    }
                    if !s.source_policy(SourceId(lookup.source))?.enabled {
                        return Err(iptv_store_sqlite::StoreError::Unavailable(
                            "Playlist disabled",
                        ));
                    }
                    let entry = (
                        s.source(SourceId(lookup.source))?,
                        s.vod_card(&lookup)?,
                        s.vod_locator(&lookup)?,
                        s.vod_series_provider_id(&lookup)?,
                        s.vod_episode_numbers(&lookup)?,
                    );
                    Ok((incarnation, entry))
                });
                Ok((identified, snapshot))
            })
            .await?;
        if let (Some(attempted), Some(identified)) = (attempted, identified) {
            *attempted = Some(identified);
        }
        let (incarnation, (source, item, locator, provider, embedded)) = snapshot?;
        let config = source.ok_or_else(unavailable)?.source.config;
        let mut item = item.ok_or_else(unavailable)?;
        let existing_session = self.vod_session(key.source, &config);
        let state = self.vod.clone();
        let work = services.clone();
        let key2 = key.clone();
        let (result, entries) = services
            .spawn(async move {
                let client = work.network_client().map_err(|_| unavailable())?;
                if cancel.is_canceled() {
                    return Err(unavailable());
                }
                let mut episodes = Vec::new();
                let mut entries = Vec::new();
                let mut movie_locator = locator.map(|(_, l)| l);
                let mut remote_progress = false;
                let mut latest_remote_episode = None;
                let mut pending_episodes = Vec::new();
                let mut episode_read_started = None;
                let mut backdrop = None;
                // Provider trailer link for the details screen's Trailer control.
                let mut trailer = None;
                let emby_read_started = crate::time::Instant::now();
                match &config {
                    SourceConfig::Emby(credentials) => {
                        let account = emby::Account::new(credentials)?;
                        let id = match &movie_locator {
                            Some(StreamLocator::Emby { item_id }) => item_id,
                            _ => provider.as_ref().ok_or_else(unavailable)?,
                        };
                        let recent =
                            state
                                .emby_sessions
                                .recent(&key2, &incarnation, emby_read_started);
                        let metadata = account.item(&client, id, &cancel).await?;
                        state.emby_sessions.retry_terminal(
                            &work,
                            &account,
                            &client,
                            key2.source,
                            &incarnation,
                        );
                        backdrop = metadata.backdrop();
                        item.progress = state
                            .emby_sessions
                            .recent(&key2, &incarnation, emby_read_started)
                            .or(recent)
                            .or_else(|| metadata.progress())
                            .unwrap_or_default();
                        item.poster = metadata.poster().or(item.poster);
                        item.duration_secs = metadata.duration_secs().or(item.duration_secs);
                        item.plot = metadata.overview.or(item.plot);
                        remote_progress = true;
                        if key2.kind == Kind::Series && retain_playback {
                            let since = crate::time::Instant::now();
                            episode_read_started = Some(since);
                            pending_episodes = state.emby_sessions.recent_episodes(
                                key2.source,
                                &incarnation,
                                since,
                            );
                            let mut seen = std::collections::HashSet::new();
                            for row in account.episodes(&client, id, &cancel).await? {
                                let progress = row.progress().unwrap_or_default();
                                let last_played = row.last_played();
                                let Some(episode) = row.episode() else {
                                    continue;
                                };
                                if !seen.insert(episode.id.clone()) {
                                    continue;
                                }
                                let key = Key {
                                    source: key2.source,
                                    kind: Kind::Episode,
                                    id: format!("{}:{}", key2.id, episode.id.as_str()),
                                };
                                if let Some(last_played) = last_played
                                    && latest_remote_episode
                                        .as_ref()
                                        .is_none_or(|(latest, _)| last_played > *latest)
                                {
                                    latest_remote_episode = Some((last_played, key.clone()));
                                }
                                let progress = state
                                    .emby_sessions
                                    .recent(&key, &incarnation, since)
                                    .or_else(|| {
                                        pending_episodes
                                            .iter()
                                            .find(|(pending, _)| *pending == key)
                                            .map(|(_, progress)| *progress)
                                    })
                                    .unwrap_or(progress);
                                entries.push((
                                    key.clone(),
                                    Entry {
                                        incarnation: incarnation.clone(),
                                        config: config.clone(),
                                        locator: episode.stream,
                                        parent: Some(key2.clone()),
                                        episode: None,
                                    },
                                ));
                                episodes.push(Episode {
                                    key,
                                    season: episode.season,
                                    number: episode.number,
                                    title: episode.title,
                                    plot: episode.plot,
                                    duration_secs: episode.duration_secs,
                                    progress,
                                });
                            }
                            episodes.sort_by_key(|episode| (episode.season, episode.number));
                        }
                    }
                    SourceConfig::Xtream(credentials) => {
                        let xt = XtreamClient::from_credentials(credentials)
                            .map_err(|_| unavailable())?;
                        if key2.kind == Kind::Series {
                            let id = provider
                                .as_deref()
                                .and_then(|id| id.parse().ok())
                                .ok_or_else(unavailable)?;
                            let response = iptv_import::on_demand::detail(
                                &client,
                                xt.series_info(id),
                                &cancel,
                            )
                            .await
                            .map_err(|_| unavailable())?;
                            let details = iptv_providers::xtream::parse_series_info(&response, id)
                                .map_err(|_| unavailable())?;
                            item.plot = details.series.plot.or(item.plot);
                            item.poster = details.series.poster.or(item.poster);
                            item.year = details.series.year.or(item.year);
                            item.rating_x10 = details.series.rating_x10.or(item.rating_x10);
                            for e in details.episodes.items.into_iter().take(20_000) {
                                let key = Key {
                                    source: key2.source,
                                    kind: Kind::Episode,
                                    id: format!("{}:{}", key2.id, e.id.as_str()),
                                };
                                entries.push((
                                    key.clone(),
                                    Entry {
                                        incarnation: incarnation.clone(),
                                        config: config.clone(),
                                        locator: e.stream,
                                        parent: Some(key2.clone()),
                                        episode: None,
                                    },
                                ));
                                episodes.push(Episode {
                                    key,
                                    season: e.season,
                                    number: e.number,
                                    title: e.title,
                                    plot: e.plot,
                                    duration_secs: e.duration_secs,
                                    progress: Progress::default(),
                                });
                            }
                        } else if let Some(StreamLocator::Xtream { stream_id, .. }) = &movie_locator
                        {
                            // Detail metadata can fail independently of a usable catalog stream.
                            if let Ok(response) = iptv_import::on_demand::detail(
                                &client,
                                xt.vod_info(*stream_id),
                                &cancel,
                            )
                            .await
                                && let Ok(details) =
                                    iptv_providers::xtream::parse_vod_info(&response, *stream_id)
                            {
                                item.plot = details.item.plot.or(item.plot);
                                item.poster = details.item.poster.or(item.poster);
                                item.year = details.item.year.or(item.year);
                                item.rating_x10 = details.item.rating_x10.or(item.rating_x10);
                                item.duration_secs =
                                    details.item.duration_secs.or(item.duration_secs);
                                trailer = details.trailer.filter(|t| !t.trim().is_empty());
                                if matches!(&details.item.stream,
StreamLocator::Url{
url,
..}
 if !url.is_empty()) || matches!(
                                    &details.item.stream,
                                    StreamLocator::Xtream {
                                        container_extension: Some(_),
                                        ..
                                    }
                                ) {
                                    movie_locator = Some(details.item.stream)
                                }
                            }
                        }
                    }
                    SourceConfig::Stalker(credentials) if key2.kind == Kind::Series => {
                        let found = if !embedded.is_empty() {
                            let mut found = Vec::new();
                            let cmd = match &movie_locator {
                                Some(StreamLocator::Stalker { cmd, .. }) => Some(cmd.clone()),
                                _ => None,
                            };
                            append_stalker(
                                &mut found,
                                iptv_providers::stalker::SeriesRow {
                                    id: key2.id.clone(),
                                    title: item.name.clone(),
                                    video_id: None,
                                    episode: false,
                                    cmd,
                                    season: false,
                                    number: 1,
                                    episodes: embedded,
                                    plot: None,
                                    duration_secs: None,
                                },
                                1,
                                None,
                            );
                            found
                        } else {
                            let mut session = match existing_session {
                                Some(s) => s,
                                None => iptv_import::on_demand::stalker_session(
                                    &client,
                                    credentials,
                                    &cancel,
                                )
                                .await
                                .map_err(|_| unavailable())?,
                            };
                            let id = provider
                                .clone()
                                .or_else(|| key2.id.rsplit(':').next().map(str::to_owned))
                                .ok_or_else(unavailable)?;
                            let cmd = match &movie_locator {
                                Some(StreamLocator::Stalker { cmd, .. }) if provider.is_none() => {
                                    Some(cmd.clone())
                                }
                                _ => None,
                            };
                            let found = stalker_episodes(
                                &client,
                                &mut session,
                                &id,
                                cmd.as_deref(),
                                &cancel,
                            )
                            .await?;
                            state
                                .sessions
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .insert(key2.source, (config.clone(), session));
                            found
                        };
                        for (e, locator, episode) in found {
                            let key = Key {
                                source: key2.source,
                                kind: Kind::Episode,
                                id: format!("{}:{}", key2.id, e.id.as_str()),
                            };
                            entries.push((
                                key.clone(),
                                Entry {
                                    incarnation: incarnation.clone(),
                                    config: config.clone(),
                                    locator,
                                    parent: Some(key2.clone()),
                                    episode,
                                },
                            ));
                            episodes.push(Episode {
                                key,
                                season: e.season,
                                number: e.number,
                                title: e.title,
                                plot: e.plot,
                                duration_secs: e.duration_secs,
                                progress: Progress::default(),
                            });
                        }
                    }
                    _ => {}
                }
                if let Some(locator) = movie_locator {
                    entries.push((
                        key2.clone(),
                        Entry {
                            incarnation: incarnation.clone(),
                            config,
                            locator,
                            parent: None,
                            episode: None,
                        },
                    ));
                }
                if cancel.is_canceled() {
                    return Err(unavailable());
                }
                let keys: Vec<_> = episodes.iter().map(|e| e.key.clone()).collect();
                let resume_key = key2.clone();
                let (progress, mut resume_episode) = if retain_playback {
                    work.read(move |s| {
                        let progress = if remote_progress {
                            Vec::new()
                        } else {
                            keys.iter()
                                .map(|k| s.vod_progress(k))
                                .collect::<iptv_store_sqlite::Result<Vec<_>>>()?
                        };
                        Ok((progress, s.vod_resume_episode(&resume_key)?))
                    })
                    .await?
                } else {
                    (Vec::new(), None)
                };
                if let Some(since) = episode_read_started {
                    for episode in &mut episodes {
                        if let Some(progress) =
                            state
                                .emby_sessions
                                .recent(&episode.key, &incarnation, since)
                        {
                            episode.progress = progress;
                        }
                    }
                    resume_episode = state
                        .emby_sessions
                        .recent_episodes(key2.source, &incarnation, since)
                        .into_iter()
                        .chain(pending_episodes)
                        .find(|(key, _)| episodes.iter().any(|episode| episode.key == *key))
                        .map(|(key, _)| key)
                        .or_else(|| latest_remote_episode.map(|(_, key)| key))
                        .or_else(|| {
                            resume_episode.filter(|key| episodes.iter().any(|e| e.key == *key))
                        })
                        .or_else(|| {
                            episodes
                                .iter()
                                .find(|e| e.progress.unfinished())
                                .map(|e| e.key.clone())
                        });
                }
                for (e, p) in episodes.iter_mut().zip(progress) {
                    e.progress = p;
                }
                Ok::<_, Error>((
                    Details {
                        item,
                        backdrop,
                        trailer,
                        episodes,
                        resume_episode,
                        incarnation,
                    },
                    entries,
                ))
            })
            .await
            .map_err(|_| unavailable())??;
        self.vod_update_session(key.source);
        self.parental_check(&target(&key))
            .await
            .map_err(|_| unavailable())?;
        let lookup = key.clone();
        let incarnation = result.incarnation.clone();
        let current = self
            .services()
            .read(move |s| {
                let source = SourceId(lookup.source);
                if s.source_incarnation(source)? != incarnation {
                    return Err(iptv_store_sqlite::StoreError::Unavailable(PLAYLIST_CHANGED));
                }
                Ok(s.source_policy(source)?.enabled)
            })
            .await?;
        // Keep the source read last, then check access without yielding:
        // an expired or revoked grant cannot survive that final store await.
        if !current || !services.is_current() || !self.parental_allowed(&target(&key)) {
            return Err(unavailable());
        }
        if retain_playback {
            if let Some(read) = series_read {
                self.vod.accept_series(read, &result)?;
            }
            // Replace just this series, including when its new list is empty.
            // A preview, failed read or stale reply never changes playback.
            let mut cache = self.vod.entries.lock().expect("VOD entries poisoned");
            if key.kind == Kind::Series {
                cache.retain(|_, entry| entry.parent.as_ref() != Some(&key));
            }
            if cache.len() + entries.len() > 30_000 {
                cache.clear();
            }
            cache.extend(entries);
        }
        Ok(result)
    }
    pub async fn vod_play(
        &self,
        details: Details,
        key: Key,
        restart: bool,
    ) -> Result<(Playing, PlaySource), Error> {
        self.prepare_vod(details, key, restart, None).await
    }

    /// A committed server reopen of an offset stream keeps the transcode.
    /// With no server-side offset, negotiate direct playback as usual.
    pub fn vod_seek_reopen_preference(timeline_offset_ms: u64) -> StreamPreference {
        if timeline_offset_ms > 0 {
            StreamPreference::Transcode
        } else {
            StreamPreference::PreferDirect
        }
    }

    /// Resolve a replacement stream at the native title position.
    pub async fn vod_reopen(
        &self,
        details: Details,
        key: Key,
        position: u64,
        preference: StreamPreference,
    ) -> Result<(Playing, PlaySource), Error> {
        self.prepare_vod(details, key, false, Some((position, preference)))
            .await
    }

    async fn prepare_vod(
        &self,
        mut details: Details,
        key: Key,
        restart: bool,
        reopen: Option<(u64, StreamPreference)>,
    ) -> Result<(Playing, PlaySource), Error> {
        let entry = self
            .vod
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .cloned()
            .ok_or_else(unavailable)?;
        let pending = self.vod.track_episode(&key, &entry);
        if let Some(parent) = &entry.parent {
            self.parental_check(&target(parent))
                .await
                .map_err(|_| unavailable())?;
        }
        self.parental_check(&target(&key))
            .await
            .map_err(|_| unavailable())?;
        let expected_item = entry.parent.as_ref().unwrap_or(&key);
        if details.item.key != *expected_item || details.incarnation != entry.incarnation {
            return Err(unavailable());
        }
        let lookup = key.clone();
        let parent = entry.parent.clone();
        let expected = entry.config.clone();
        let incarnation = entry.incarnation.clone();
        if !restart {
            self.vod.wait_for_progress(Some(&key), None).await?;
        }
        let progress = self
            .services()
            .read(move |s| {
                s.vod_read_snapshot(|s| {
                    let valid = s
                        .source_incarnation(SourceId(lookup.source))
                        .is_ok_and(|v| v == incarnation)
                        && s.vod_card(parent.as_ref().unwrap_or(&lookup))?.is_some()
                        && s.source_policy(SourceId(lookup.source))?.enabled
                        && s.source(SourceId(lookup.source))?
                            .is_some_and(|s| s.source.config == expected);
                    if !valid {
                        return Err(iptv_store_sqlite::StoreError::Unavailable(
                            "Playlist changed",
                        ));
                    }
                    s.vod_progress(&lookup)
                })
            })
            .await?;
        if key.kind == Kind::Episode {
            details.resume_episode = Some(key.clone());
        }
        let title = details.episodes.iter().find(|e| e.key == key).map_or_else(
            || details.item.name.clone(),
            |e| format!("{} · {}", details.item.name, e.title),
        );
        let mut playing = Playing {
            key: key.clone(),
            parent: entry.parent.clone(),
            title,
            progress: if restart {
                Progress::default()
            } else {
                progress
            },
            details,
            last_saved_ms: None,
            ended: false,
        };
        let services = self.services();
        let work = services.clone();
        let existing_session = self.vod_session(key.source, &entry.config);
        let state = self.vod.clone();
        let playing_source = key.source;
        let expected_config = entry.config.clone();
        let expected_incarnation = entry.incarnation.clone();
        let allow_https_downgrade = self.allows_https_downgrade();
        let (source, remote) = services
            .spawn(async move {
                let mut remote = None;
                let mut source = match (&entry.config, &entry.locator) {
                    (_, StreamLocator::Url { url, headers, .. }) => {
                        PlaySource::new(url).with_headers(headers)
                    }
                    (
                        SourceConfig::Xtream(c),
                        StreamLocator::Xtream {
                            stream_id,
                            container_extension,
                        },
                    ) => {
                        let xt = XtreamClient::from_credentials(c).map_err(|_| unavailable())?;
                        let url = if key.kind == Kind::Episode {
                            xt.episode_url(*stream_id, container_extension.as_deref())
                        } else {
                            xt.movie_url(*stream_id, container_extension.as_deref())
                        }
                        .ok_or_else(unavailable)?;
                        let mut source = PlaySource::new(url);
                        source.public_only = xt.stream_must_be_public(&source.url);
                        source
                    }
                    (SourceConfig::Emby(credentials), StreamLocator::Emby { item_id }) => {
                        let net = work.network_client().map_err(|_| unavailable())?;
                        let account = emby::Account::new(credentials)?;
                        let emby_read_started = crate::time::Instant::now();
                        let recent =
                            state
                                .emby_sessions
                                .recent(&key, &entry.incarnation, emby_read_started);
                        let item = account.item(&net, item_id, &CancelToken::new()).await?;
                        let saved = state
                            .emby_sessions
                            .recent(&key, &entry.incarnation, emby_read_started)
                            .or(recent)
                            .or_else(|| item.progress())
                            .unwrap_or_default();
                        let (position, preference) = reopen.unwrap_or_else(|| {
                            (
                                if restart { 0 } else { saved.resume_ms() },
                                StreamPreference::PreferDirect,
                            )
                        });
                        let (source, reporter) = account
                            .playback(&net, item_id, position, preference)
                            .await?;
                        remote = Some((
                            Progress {
                                position_ms: position,
                                completed: !restart && reopen.is_none() && saved.completed,
                                ..saved
                            },
                            reporter,
                        ));
                        source
                    }
                    (SourceConfig::Stalker(c), StreamLocator::Stalker { cmd, .. }) => {
                        let client = work.network_client().map_err(|_| unavailable())?;
                        let cancel = iptv_import::CancelToken::new();
                        let mut session = match existing_session {
                            Some(s) => s,
                            None => iptv_import::on_demand::stalker_session(&client, c, &cancel)
                                .await
                                .map_err(|_| unavailable())?,
                        };
                        let direct = if entry.episode.is_none() {
                            match session.resolve_stream(&entry.locator, true) {
                                Ok(iptv_providers::stalker::Resolve::Play(url)) => Some(url),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let url = match direct {
                            Some(url) => url,
                            None => iptv_import::on_demand::stalker_episode_link(
                                &client,
                                &mut session,
                                cmd,
                                entry.episode,
                                &cancel,
                            )
                            .await
                            .map_err(|_| unavailable())?,
                        };
                        let source = iptv_guide::playback::StalkerLink::source(&session, url, &[]);
                        state
                            .sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(key.source, (entry.config.clone(), session));
                        source
                    }
                    _ => return Err(unavailable()),
                };
                source.allow_https_downgrade = allow_https_downgrade;
                if let SourceConfig::Xtream(c) = &entry.config
                    && let Some(ua) = &c.user_agent
                {
                    source.default_header("User-Agent", ua);
                }
                if let SourceConfig::M3u(c) = &entry.config {
                    if let Some(ua) = &c.user_agent {
                        source.default_header("User-Agent", ua);
                    }
                    if let Some(r) = &c.referrer {
                        source.default_header("Referer", r);
                    }
                }
                source.default_header(
                    "User-Agent",
                    &crate::settings::network_config(&work.settings()).user_agent,
                );
                Ok::<_, Error>((source, remote))
            })
            .await
            .map_err(|_| unavailable())??;
        // Portal authentication and link creation can outlive a playlist edit,
        // disable or deletion. The old catalog's result is no longer authority.
        if let Some(parent) = &playing.parent {
            self.parental_check(&target(parent))
                .await
                .map_err(|_| unavailable())?;
        }
        self.parental_check(&target(&playing.key))
            .await
            .map_err(|_| unavailable())?;
        let lookup = playing.key.clone();
        let parent = playing.parent.clone();
        let current = self
            .services()
            .read(move |s| {
                Ok(s.source_incarnation(SourceId(lookup.source))
                    .is_ok_and(|v| v == expected_incarnation)
                    && s.source_policy(SourceId(lookup.source))?.enabled
                    && s.vod_card(parent.as_ref().unwrap_or(&lookup))?.is_some()
                    && s.source(SourceId(lookup.source))?
                        .is_some_and(|s| s.source.config == expected_config))
            })
            .await?;
        #[cfg(test)]
        {
            let completion = self.vod.playback_completion.lock().unwrap().take();
            if let Some((arrived, release)) = completion {
                let _ = arrived.send(());
                let _ = release.await;
            }
        }
        if !current
            || !services.is_current()
            || !self.parental_allowed(&target(&playing.key))
            || playing
                .parent
                .as_ref()
                .is_some_and(|parent| !self.parental_allowed(&target(parent)))
            || pending.is_some_and(|episode| episode.removed.load(Ordering::Acquire))
        {
            return Err(unavailable());
        }
        if let Some((progress, reporter)) = remote {
            playing.progress = progress;
            self.vod.emby_sessions.reserve(
                &services,
                &source,
                playing.key.clone(),
                playing.details.incarnation.clone(),
                reporter,
            );
        }
        self.vod_update_session(playing_source);
        Ok((playing, source))
    }
    /// Apply a sample to the existing playing title and capture its pending
    /// effects. Run the returned continuation after releasing the player state.
    /// The caller still owns admission of native samples and episode-end UI.
    pub fn prepare_vod_observation(
        playing: &mut iptv_core::vod::Playing,
        source: &PlaySource,
        sample: Option<iptv_core::on_demand::Progress>,
        ended: bool,
        closing: bool,
    ) -> (bool, Option<impl FnOnce(&Runtime) + use<>>) {
        let change = sample.map(|sample| playing.observe_progress(sample, ended));
        let just_ended = change.is_some_and(|change| change.just_ended);
        let write = change.filter(|change| change.checkpoint).map(|change| {
            (
                playing.key.clone(),
                playing.parent.clone(),
                playing.progress,
                playing.details.incarnation.clone(),
                change.series_completed,
            )
        });
        let observed = sample.is_some();
        let report = ((observed || closing || ended)
            && iptv_providers::emby::is_authenticated_stream(source))
        .then(|| (source.clone(), playing.progress));
        let apply = (report.is_some() || write.is_some()).then_some(move |runtime: &Runtime| {
            if let Some((source, position)) = report {
                if observed {
                    runtime.observe_vod_session(&source, position);
                }
                if closing || ended {
                    runtime.stop_vod_session(&source, position, ended);
                }
            }
            if let Some((key, parent, progress, incarnation, series_completed)) = write {
                let completed_parent = parent
                    .as_ref()
                    .filter(|_| series_completed)
                    .map(|parent| (parent.clone(), incarnation.clone()));
                runtime.queue_vod_progress(key, parent, progress, incarnation);
                if let Some((parent, incarnation)) = completed_parent {
                    runtime.queue_vod_progress(
                        parent,
                        None,
                        Progress {
                            completed: true,
                            ..Default::default()
                        },
                        incarnation,
                    );
                }
            }
        });
        (just_ended, apply)
    }

    /// Submit a native VOD checkpoint to its server session, when present.
    pub fn observe_vod_session(&self, source: &PlaySource, progress: Progress) {
        self.vod
            .emby_sessions
            .observe(&self.services(), source, progress);
    }

    /// End the server session with the final native checkpoint.
    pub fn stop_vod_session(&self, source: &PlaySource, progress: Progress, ended: bool) {
        if iptv_providers::emby::is_authenticated_stream(source) {
            self.vod
                .emby_sessions
                .stop(&self.services(), source, progress, ended);
        }
    }

    pub(crate) fn drain_vod_sessions(&self, deadline: crate::time::Instant) -> bool {
        self.vod.emby_sessions.drain(&self.services(), deadline)
    }

    pub fn queue_vod_progress(
        &self,
        key: Key,
        parent: Option<Key>,
        progress: Progress,
        incarnation: String,
    ) {
        let (completed, saved) = watch::channel(());
        let queued = Arc::new(AtomicBool::new(true));
        let mut writes = self
            .vod
            .progress_writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        writes.by_key.retain(|_, saved| saved.has_changed().is_ok());
        writes.by_key.insert(key.clone(), saved.clone());
        if let Some(parent) = &parent {
            writes.by_key.insert(parent.clone(), saved.clone());
        }
        writes.latest = Some(PendingProgress {
            saved,
            queued: queued.clone(),
        });
        let _queued = self.services().call(move |s| {
            queued.store(false, Ordering::Relaxed);
            let result = save_progress(s, key, parent, progress, incarnation);
            drop(completed);
            result
        });
    }
    pub async fn vod_save_progress(
        &self,
        key: Key,
        parent: Option<Key>,
        progress: Progress,
        incarnation: String,
    ) -> Result<(), Error> {
        Ok(self
            .services()
            .call(move |s| save_progress(s, key, parent, progress, incarnation))
            .await?)
    }
}

fn save_progress(
    store: &mut iptv_store_sqlite::Store,
    key: Key,
    parent: Option<Key>,
    progress: Progress,
    incarnation: String,
) -> iptv_store_sqlite::Result<()> {
    let valid = store
        .source_incarnation(SourceId(key.source))
        .is_ok_and(|v| v == incarnation)
        && store.source_policy(SourceId(key.source))?.enabled
        && parent
            .as_ref()
            .is_none_or(|p| p.source == key.source && p.kind == Kind::Series)
        && (key.kind != Kind::Episode || parent.is_some())
        && store.vod_card(parent.as_ref().unwrap_or(&key))?.is_some();
    if !valid {
        return Err(iptv_store_sqlite::StoreError::Unavailable(
            "Playlist changed",
        ));
    }
    store.save_vod_progress(&key, parent.as_ref().map(|p| p.id.as_str()), progress)
}

async fn stalker_episodes(
    client: &crate::network::Client,
    session: &mut iptv_providers::stalker::StalkerSession,
    id: &str,
    parent_cmd: Option<&str>,
    cancel: &iptv_import::CancelToken,
) -> Result<Vec<(iptv_providers::model::Episode, StreamLocator, Option<u32>)>, Error> {
    let started = crate::time::Instant::now();
    let mut requests = 0;
    let mut out = Vec::new();
    let native = parent_cmd.is_none();
    for page in 1..=100 {
        requests += 1;
        if requests > 200 || started.elapsed() > std::time::Duration::from_secs(30) {
            return Err(unavailable());
        }
        let response = iptv_import::on_demand::stalker_detail(
            client,
            session,
            |s| s.series_page(id, None, page, native),
            cancel,
        )
        .await
        .map_err(|_| unavailable())?;
        let rows =
            iptv_providers::stalker::parse_series_rows(&response).map_err(|_| unavailable())?;
        if rows.is_empty() {
            break;
        }
        let mut changed = false;
        for row in rows {
            if !row.episodes.is_empty() {
                let before = out.len();
                let season = if native { row.number } else { 1 };
                append_stalker(&mut out, row, season, parent_cmd);
                changed |= out.len() > before;
            } else if row.season {
                let before_season = out.len();
                for ep_page in 1..=100 {
                    requests += 1;
                    if requests > 200 || started.elapsed() > std::time::Duration::from_secs(30) {
                        return Err(unavailable());
                    }
                    let response = iptv_import::on_demand::stalker_detail(
                        client,
                        session,
                        |s| {
                            s.series_page(
                                row.video_id.as_deref().unwrap_or(id),
                                Some(&row.id),
                                ep_page,
                                native,
                            )
                        },
                        cancel,
                    )
                    .await
                    .map_err(|_| unavailable())?;
                    let episodes = iptv_providers::stalker::parse_series_rows(&response)
                        .map_err(|_| unavailable())?;
                    if episodes.is_empty() {
                        break;
                    }
                    let before = out.len();
                    for ep in episodes {
                        append_stalker(&mut out, ep, row.number, parent_cmd);
                    }
                    if out.len() == before {
                        break;
                    }
                }
                changed |= out.len() > before_season;
            } else {
                let before = out.len();
                append_stalker(&mut out, row, 1, parent_cmd);
                changed |= out.len() > before;
            }
        }
        if out.len() > 20_000 {
            return Err(unavailable());
        }
        if !changed {
            break;
        }
    }
    out.sort_by_key(|(e, _, _)| (e.season, e.number));
    Ok(out)
}

fn append_stalker(
    out: &mut Vec<(iptv_providers::model::Episode, StreamLocator, Option<u32>)>,
    row: iptv_providers::stalker::SeriesRow,
    season: u32,
    parent_cmd: Option<&str>,
) {
    if row.episodes.is_empty() && (row.season || !row.episode) {
        return;
    }
    let numbers = if row.episodes.is_empty() {
        vec![row.number]
    } else {
        row.episodes.clone()
    };
    for number in numbers {
        let Some(cmd) = row.cmd.as_deref().or(parent_cmd) else {
            continue;
        };
        let id = iptv_providers::ContentId::from_stored(format!(
            "st:episode:{season}:{}:{number}",
            row.id
        ));
        if out.iter().any(|(e, _, _)| e.id == id) {
            continue;
        }
        let locator = StreamLocator::Stalker {
            cmd: cmd.into(),
            link: Default::default(),
        };
        let title = if row.episodes.is_empty() {
            row.title.clone()
        } else {
            format!("{} · {number}", row.title)
        };
        let e = iptv_providers::model::Episode {
            id,
            provider_id: Some(row.id.clone()),
            season,
            number,
            title,
            plot: row.plot.clone(),
            image: None,
            duration_secs: row.duration_secs,
            stream: locator.clone(),
        };
        out.push((e, locator, Some(number)));
    }
}

pub fn target(key: &Key) -> iptv_core::parental::Target {
    use iptv_core::parental::ContentKind;
    iptv_core::parental::Target {
        source: key.source,
        id: key.id.clone(),
        kind: match key.kind {
            Kind::Movie => ContentKind::Movie,
            Kind::Series => ContentKind::Series,
            Kind::Episode => ContentKind::Episode,
        },
    }
}

impl Runtime {
    /// Derives the parental authorization target of an on-demand identity.
    pub fn vod_target(key: &Key) -> iptv_core::parental::Target {
        target(key)
    }
}

/// Opaque authority captured for one already-resolved on-demand selection.
/// It retains the original credentials/incarnation rather than rebinding an
/// edited source while a native handoff is pending.
#[derive(Clone)]
pub struct PublicationAuthority {
    episode: Option<Arc<PendingEpisode>>,
    key: Key,
    parent: Option<Key>,
    incarnation: String,
    config: SourceConfig,
}
impl Runtime {
    pub fn vod_publication_authority(
        &self,
        playing: &Playing,
    ) -> Result<PublicationAuthority, Error> {
        let entries = self
            .vod
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries
            .get(&playing.key)
            .filter(|entry| {
                entry.incarnation == playing.details.incarnation && entry.parent == playing.parent
            })
            .ok_or_else(unavailable)?;
        Ok(PublicationAuthority {
            episode: self.vod.track_episode(&playing.key, entry),
            key: playing.key.clone(),
            parent: entry.parent.clone(),
            incarnation: entry.incarnation.clone(),
            config: entry.config.clone(),
        })
    }
    pub fn validate_vod_publication(
        &self,
        authority: PublicationAuthority,
    ) -> impl std::future::Future<Output = bool> + Send + use<> {
        let services = self.services();
        async move {
            let episode = authority.episode;
            let current = services
                .read(move |store| {
                    store.vod_read_snapshot(|store| {
                        let source = SourceId(authority.key.source);
                        Ok(store
                            .source_incarnation(source)
                            .is_ok_and(|incarnation| incarnation == authority.incarnation)
                            && store.source_policy(source)?.enabled
                            && store
                                .source(source)?
                                .is_some_and(|source| source.source.config == authority.config)
                            && store
                                .vod_card(authority.parent.as_ref().unwrap_or(&authority.key))?
                                .is_some())
                    })
                })
                .await
                .unwrap_or(false);
            current && episode.is_none_or(|episode| !episode.removed.load(Ordering::Acquire))
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    #[tokio::test(flavor = "current_thread")]
    async fn playback_rechecks_movie_and_episode_parent_grants_after_the_final_read() {
        use iptv_core::parental::Pin;
        use iptv_providers::{
            ContentId, SecretUrl,
            model::{M3uSourceConfig, Source, VodItem},
        };
        for episode in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
                Ok(crate::model::DatabaseKey::from_bytes([0x68; 32]))
            }));
            owner.start_services();
            let config = SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            });
            let stored = config.clone();
            let source = owner
                .services()
                .call(move |store| {
                    let source = store.add_source(&Source {
                        name: "Generated completion fence".into(),
                        config: stored,
                    })?;
                    let item = VodItem {
                        id: ContentId::from_stored("generated-parent"),
                        provider_id: None,
                        name: "Generated title".into(),
                        groups: vec![],
                        poster: None,
                        plot: None,
                        year: None,
                        rating_x10: None,
                        added: None,
                        duration_secs: None,
                        stream: StreamLocator::Url {
                            url: "https://example.test/generated.mp4".into(),
                            headers: vec![],
                            properties: vec![],
                        },
                        is_series: episode,
                        episode_numbers: vec![],
                    };
                    if episode {
                        let series = iptv_providers::model::Series {
                            id: item.id,
                            provider_id: item.provider_id,
                            name: item.name,
                            groups: item.groups,
                            poster: item.poster,
                            plot: item.plot,
                            year: item.year,
                            rating_x10: item.rating_x10,
                            last_modified: None,
                        };
                        store.replace_catalog(source, &[], &[], &[], &[series])?;
                    } else {
                        store.replace_catalog(source, &[], &[], &[item], &[])?;
                    }
                    Ok(source)
                })
                .await
                .unwrap();
            let parent = Key {
                source: source.0,
                kind: if episode { Kind::Series } else { Kind::Movie },
                id: "generated-parent".into(),
            };
            let mut settings = (*owner.settings()).clone();
            settings
                .set("parental.vod_enabled", iptv_settings::Value::Bool(true))
                .unwrap();
            *owner.services().shared_settings().write().unwrap() =
                Some(std::sync::Arc::new(settings));
            owner
                .parental_change_pin(None, Pin::parse("2468").unwrap())
                .await
                .unwrap();
            let protected = target(&parent);
            owner
                .parental_set_blocked(protected.clone(), true)
                .await
                .unwrap();
            owner
                .parental_authorize(protected, Pin::parse("2468").unwrap())
                .await
                .unwrap();
            let details = owner.vod_details(parent.clone()).await.unwrap();
            let key = if episode {
                let key = Key {
                    kind: Kind::Episode,
                    id: "generated-episode".into(),
                    ..parent.clone()
                };
                let incarnation = details.incarnation.clone();
                owner.vod.entries.lock().unwrap().insert(
                    key.clone(),
                    Entry {
                        incarnation,
                        config: config.clone(),
                        locator: StreamLocator::Url {
                            url: "https://example.test/generated-episode.mp4".into(),
                            headers: vec![],
                            properties: vec![],
                        },
                        parent: Some(parent),
                        episode: None,
                    },
                );
                key
            } else {
                parent
            };
            let (arrived, waiting) = tokio::sync::oneshot::channel();
            let (release, held) = tokio::sync::oneshot::channel();
            *owner.vod.playback_completion.lock().unwrap() = Some((arrived, held));
            let playing = owner.vod_play(details, key, false);
            tokio::pin!(playing);
            tokio::select! {
                result = &mut playing => panic!("playback passed its final completion hold: {}", result.is_ok()),
                arrived = tokio::time::timeout(std::time::Duration::from_secs(5), waiting) => arrived.unwrap().unwrap(),
            }
            owner.parental_lock();
            release.send(()).unwrap();
            assert!(
                playing.await.is_err(),
                "revocation must fence the final movie or parent capability"
            );
            assert!(owner.drain_services());
        }
    }

    #[test]
    fn catalog_authorization_only_loads_the_returned_movie_identities() {
        use iptv_providers::{
            HttpResponse, SecretUrl,
            model::{M3uSourceConfig, Source},
        };
        use std::rc::Rc;
        let directory = tempfile::tempdir().unwrap();
        let database_key = crate::model::DatabaseKey::from_bytes([0x76; 32]);
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &database_key,
        )
        .unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated bounded catalog".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let mut playlist = String::from("#EXTM3U\n");
        for channel in 0..5000 {
            playlist.push_str(&format!("#EXTINF:-1 group-title=\"Generated live\",Generated channel {channel}\nhttps://example.test/generated/{channel}.ts\n"));
        }
        let parsed = iptv_providers::m3u::parse_m3u(&playlist);
        let movies=iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
            r#"[{"stream_id":1,"name":"Generated movie one"},{"stream_id":2,"name":"Generated movie two"}]"#,
        )).unwrap();
        store
            .replace_catalog(
                source,
                &parsed.groups,
                &parsed.channels.items,
                &movies.items,
                &[],
            )
            .unwrap();
        let live =
            iptv_core::parental::Target::live(source.0, parsed.channels.items[0].id.as_str());
        drop(store);
        let mut settings = iptv_settings::Settings::new();
        settings
            .set("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        std::fs::write(
            directory.path().join("settings.json"),
            settings.to_json_string(),
        )
        .unwrap();
        let owner = Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            move |_| Ok(database_key.clone()),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        crate::settings::load(&owner);
        let (cards, _, _, _) = owner
            .services()
            .block_on(owner.vod_catalog(Query::default(), 0))
            .unwrap();
        assert_eq!(cards.len(), 2);
        assert!(
            !owner.parental_allowed(&live),
            "a VOD page must not populate unrelated live-channel ancestry"
        );
        assert!(owner.drain_services());
    }
    /// Holds the analysis lane, then checks that `read` (a discovery page
    /// or window) waits behind it while the guide's reader still answers,
    /// and that closing the shelf cancels it before it runs.
    fn waits_off_the_guide_reader(
        owner: &Runtime,
        read: impl std::future::Future<Output = Result<iptv_core::vod::DiscoveryPage, Error>>,
    ) {
        use std::{
            task::{Context, Waker},
            time::Duration,
        };
        // A long analysis (another sort, an inspection) holds its lane.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel::<()>();
        let _occupied = owner.services().analyze(move |_| {
            let _ = started.send(());
            let _ = held.recv_timeout(Duration::from_secs(20));
            Ok(())
        });
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut read = std::pin::pin!(read);
        let mut context = Context::from_waker(Waker::noop());
        assert!(
            std::future::Future::poll(read.as_mut(), &mut context).is_pending(),
            "the read waits behind the analysis lane"
        );
        // The guide's reader is not queued behind it.
        let sources = owner
            .services()
            .block_on(owner.services().read(|s| s.vod_sources()))
            .unwrap();
        assert_eq!(sources.len(), 1);
        // The shelf closes before the read ran: it is canceled, not run.
        owner.vod_discovery_cancel();
        release.send(()).unwrap();
        assert!(owner.services().block_on(read).is_err());
    }
    /// Both shelves can be expensive (a large library to sort, a long
    /// watch history to rank): their pages and their windows around a
    /// focused title wait on the analysis lane, so the reader that serves
    /// guide pages stays free, and closing the shelf cancels a read that
    /// has not finished.
    #[test]
    fn discovery_leaves_the_guide_reader_free_and_is_canceled_with_its_shelf() {
        use iptv_core::vod::{DiscoveryQuery, Shelf};
        use iptv_providers::{
            HttpResponse, SecretUrl,
            model::{M3uSourceConfig, Source},
        };
        use std::rc::Rc;
        let directory = tempfile::tempdir().unwrap();
        let database_key = crate::model::DatabaseKey::from_bytes([0x72; 32]);
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &database_key,
        )
        .unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated discovery playlist".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated-discovery.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let movies = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
            r#"[{"stream_id":1,"name":"Generated newer","added":"1700000200"},{"stream_id":2,"name":"Generated older","added":"1700000100"}]"#,
        ))
        .unwrap();
        store
            .replace_catalog(source, &[], &[], &movies.items, &[])
            .unwrap();
        let older = Key {
            source: source.0,
            kind: Kind::Movie,
            id: movies.items[1].id.to_string(),
        };
        store
            .save_vod_progress(
                &older,
                None,
                Progress::observed(30_000, Some(120_000), false),
            )
            .unwrap();
        drop(store);
        let owner = Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            move |_| Ok(database_key.clone()),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        crate::settings::load(&owner);
        let names = |page: iptv_core::vod::DiscoveryPage| {
            page.cards.into_iter().map(|c| c.name).collect::<Vec<_>>()
        };
        for (shelf, expected) in [
            (Shelf::ContinueWatching, vec!["Generated older"]),
            (
                Shelf::RecentlyAdded,
                vec!["Generated newer", "Generated older"],
            ),
        ] {
            let first = DiscoveryQuery::first(shelf);
            let page = owner
                .services()
                .block_on(owner.vod_discovery(first))
                .unwrap();
            assert_eq!(names(page), expected, "{shelf:?}");
            waits_off_the_guide_reader(&owner, owner.vod_discovery(first));
            waits_off_the_guide_reader(&owner, owner.vod_discovery_around(shelf, older.clone()));
            // Closing before a host polls the future must not start a new,
            // uncanceled query when the queued task eventually runs.
            let pending = owner.vod_discovery(first);
            owner.vod_discovery_cancel();
            assert!(owner.services().block_on(pending).is_err(), "{shelf:?}");
            let pending = owner.vod_discovery_around(shelf, older.clone());
            owner.vod_discovery_cancel();
            assert!(owner.services().block_on(pending).is_err(), "{shelf:?}");
            // A later shelf reads normally, its window around the title too.
            let window = owner
                .services()
                .block_on(owner.vod_discovery_around(shelf, older.clone()))
                .unwrap();
            assert_eq!(window.start, 0);
            assert!(window.cards.iter().any(|c| c.key == older), "{shelf:?}");
            assert_eq!(
                names(
                    owner
                        .services()
                        .block_on(owner.vod_discovery(first))
                        .unwrap()
                ),
                expected
            );
        }
        assert!(owner.drain_services());
    }
    #[tokio::test]
    async fn continue_watching_reads_the_queued_position_on_both_lanes() {
        use iptv_core::vod::{DiscoveryQuery, Shelf};
        use iptv_providers::{
            HttpResponse, SecretUrl,
            model::{M3uSourceConfig, Source},
        };
        use std::{
            sync::mpsc,
            task::{Context, Waker},
            time::Duration,
        };

        let directory = tempfile::tempdir().unwrap();
        let database_key = crate::model::DatabaseKey::from_bytes([0x73; 32]);
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &database_key,
        )
        .unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated playback history".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/history.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let movies = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
            r#"[{"stream_id":1,"name":"Generated movie"}]"#,
        ))
        .unwrap();
        store
            .replace_catalog(source, &[], &[], &movies.items, &[])
            .unwrap();
        let movie = Key {
            source: source.0,
            kind: Kind::Movie,
            id: movies.items[0].id.to_string(),
        };
        let incarnation = store.source_incarnation(source).unwrap();
        drop(store);

        let owner = Runtime::new(crate::Ports::new(directory.path().into(), move |_| {
            Ok(database_key.clone())
        }));
        owner.start_services();
        let query = Query {
            continue_watching: true,
            ..Default::default()
        };
        let shelf = DiscoveryQuery::first(Shelf::ContinueWatching);
        // Start the normal reader and leave analysis cold. First opening the
        // shelf must work from an already-migrated store while the writer waits.
        assert!(
            owner
                .vod_catalog(query.clone(), 0)
                .await
                .unwrap()
                .0
                .is_empty()
        );

        let (release, held) = mpsc::channel::<()>();
        let (entered, busy) = tokio::sync::oneshot::channel();
        let _hold = owner.services().call(move |_| {
            let _ = entered.send(());
            let _ = held.recv();
            Ok(())
        });
        let limit = Duration::from_secs(5);
        tokio::time::timeout(limit, busy).await.unwrap().unwrap();

        // With no progress queued, both paths must still read while the writer is busy.
        let empty = tokio::time::timeout(limit, async {
            tokio::join!(
                owner.vod_catalog(query.clone(), 0),
                owner.vod_discovery(shelf)
            )
        })
        .await
        .unwrap();
        assert!(empty.0.unwrap().0.is_empty());
        assert!(empty.1.unwrap().cards.is_empty());

        let position = Progress::observed(30_000, Some(120_000), false);
        owner.queue_vod_progress(movie.clone(), None, position, incarnation);
        let list = ListQuery::Catalog {
            query: query.clone(),
            offset: 0,
            at_least: 1,
        };
        let discovery_list = ListQuery::Discovery(shelf);
        let saved = owner
            .vod_queued_progress(&list)
            .expect("save is queued behind the gate");
        assert!(owner.vod_queued_progress(&discovery_list).is_some());
        let (catalog_snapshot, discovery_snapshot) = tokio::time::timeout(limit, async {
            tokio::join!(
                owner.vod_list(list, false),
                owner.vod_list(discovery_list, false)
            )
        })
        .await
        .unwrap();
        assert!(catalog_snapshot.unwrap().page.cards.is_empty());
        assert!(discovery_snapshot.unwrap().page.cards.is_empty());

        let mut catalog = std::pin::pin!(owner.vod_catalog(query, 0));
        let mut discovery = std::pin::pin!(owner.vod_discovery(shelf));
        let mut context = Context::from_waker(Waker::noop());
        assert!(catalog.as_mut().poll(&mut context).is_pending());
        assert!(discovery.as_mut().poll(&mut context).is_pending());
        // If either path already submitted its read, its lane will take the
        // stale snapshot before this fence completes and the writer resumes.
        owner.services().read(|_| Ok(())).await.unwrap();
        owner.services().analyze(|_| Ok(())).await.unwrap();
        release.send(()).unwrap();
        tokio::time::timeout(limit, saved).await.unwrap();

        let (catalog, discovery) =
            tokio::time::timeout(limit, async { tokio::join!(catalog, discovery) })
                .await
                .unwrap();
        let catalog = catalog.unwrap().0;
        let discovery = discovery.unwrap().cards;
        assert_eq!(
            (
                catalog.first().map(|card| &card.key),
                discovery.first().map(|card| &card.key)
            ),
            (Some(&movie), Some(&movie)),
            "both Continue watching entry points see the requested save"
        );
    }

    #[test]
    fn dropping_the_owner_cancels_abandoned_discovery_before_its_fallback_drain() {
        use std::sync::mpsc;
        use std::time::Duration;
        let directory = tempfile::tempdir().unwrap();
        let key = crate::model::DatabaseKey::from_bytes([0x75; 32]);
        let owner = Runtime::new(crate::Ports::new(directory.path().into(), move |_| {
            Ok(key.clone())
        }));
        owner.start_services();
        let services = owner.services();
        // Make the writer and its shutdown barrier real, not an unopened lane.
        services.block_on(services.call(|_| Ok(()))).unwrap();
        let cancel = owner.vod.begin_discovery();
        let (started, running) = mpsc::channel();
        let (finished, result) = mpsc::channel();
        let waiting = services.clone();
        let abandoned = services.analyze(move |_| {
            started.send(()).unwrap();
            // An abandoned query still occupies the real analysis worker.
            // Owner closure wakes it at the start of fallback draining; the
            // query cancellation must already have happened by that boundary.
            let closed = waiting.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), waiting.closed()).await
            });
            finished
                .send(closed.is_ok() && cancel.is_canceled())
                .unwrap();
            Ok(())
        });
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(abandoned);
        drop(owner);
        assert!(
            result.recv_timeout(Duration::from_secs(10)).unwrap(),
            "owner disposal must cancel discovery before awaiting its analysis barrier"
        );
        assert!(!services.is_current());
    }

    #[test]
    fn retry_cannot_contact_credentials_changed_after_its_preflight() {
        use iptv_core::vod::DetailsRecovery;
        use iptv_providers::{
            HttpResponse, Secret,
            model::{Source, XtreamCredentials},
        };
        use std::rc::Rc;
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::{Duration, Instant},
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let database_key = crate::model::DatabaseKey::from_bytes([0x72; 32]);
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &database_key,
        )
        .unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated retry authority".into(),
                config: SourceConfig::Xtream(XtreamCredentials {
                    server_url: format!("http://{address}"),
                    username: Secret::new("generated-original"),
                    password: Secret::new("generated-password"),
                    user_agent: None,
                }),
            })
            .unwrap();
        let series = iptv_providers::xtream::parse_series_list(&HttpResponse::ok(
            r#"[{"series_id":41,"name":"Generated retry series"}]"#,
        ))
        .unwrap();
        store
            .replace_catalog(source, &[], &[], &[], &series.items)
            .unwrap();
        let incarnation = store.source_incarnation(source).unwrap();
        let stored_source = store.source(source).unwrap().unwrap();
        let key = Key {
            source: source.0,
            kind: Kind::Series,
            id: series.items[0].id.to_string(),
        };
        drop(store);
        let owner = Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            move |_| Ok(database_key.clone()),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();

        // The first Details read must reserve the series before waiting on
        // a cold source lookup. A later request for the same series owns
        // the next ticket, even if both await the same stalled reader.
        let services = owner.services();
        let (entered, waiting) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let held = services.read(move |_| {
            entered.send(()).unwrap();
            let _ = blocked.recv();
            Ok(())
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(owner.playlist_incarnation(source).is_none());
        {
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            let mut first = std::pin::pin!(owner.vod_details_attempt(key.clone(), None));
            assert!(first.as_mut().poll(&mut context).is_pending());
            let first_ticket = owner
                .vod
                .series_reads
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .expect("cold Details registers its series ticket before the identity read");
            let mut second = std::pin::pin!(owner.vod_details_attempt(key.clone(), None));
            assert!(second.as_mut().poll(&mut context).is_pending());
            let second_ticket = owner
                .vod
                .series_reads
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap();
            assert!(!first_ticket.ptr_eq(&second_ticket));
        }
        release.send(()).unwrap();
        services.block_on(held).unwrap();

        assert!(
            owner
                .services()
                .block_on(owner.vod_is_incarnation(source.0, incarnation.clone()))
                .unwrap()
        );
        let sql = rusqlite::Connection::open(directory.path().join("iptv.sqlite")).unwrap();
        let key_literal = format!("x'{}'", "72".repeat(32));
        sql.pragma_update(None, "key", key_literal).unwrap();
        sql.execute_batch("ALTER TABLE parental_security RENAME TO generated_parental_failure")
            .unwrap();
        let from_disk = owner
            .services()
            .block_on(owner.vod_details_attempt(key.clone(), None))
            .unwrap_err();
        sql.execute_batch("ALTER TABLE guide_revisions RENAME TO generated_unknown_identity")
            .unwrap();
        let unbound = owner
            .services()
            .block_on(owner.vod_details_attempt(key.clone(), None))
            .unwrap_err();
        sql.execute_batch("ALTER TABLE generated_unknown_identity RENAME TO guide_revisions")
            .unwrap();
        crate::library::install(
            &owner,
            crate::LibrarySnapshot {
                details: [(source, stored_source)].into(),
                ..Default::default()
            },
        );
        let bound = owner
            .services()
            .block_on(owner.vod_details_attempt(key.clone(), None))
            .unwrap_err();
        sql.execute_batch("ALTER TABLE generated_parental_failure RENAME TO parental_security")
            .unwrap();
        assert_eq!(from_disk.1, DetailsRecovery::Retry(incarnation.clone()));
        assert_eq!(unbound.1, DetailsRecovery::SelectAgain);
        assert_eq!(bound.1, DetailsRecovery::Retry(incarnation.clone()));

        // A temporarily unavailable incarnation lookup is not evidence of
        // replacement. Restore the fixture before proving the next retry.
        sql.execute_batch("ALTER TABLE guide_revisions RENAME TO generated_delayed_revisions")
            .unwrap();
        let failed = owner
            .services()
            .block_on(owner.vod_is_incarnation(source.0, incarnation.clone()));
        sql.execute_batch("ALTER TABLE generated_delayed_revisions RENAME TO guide_revisions")
            .unwrap();
        assert!(failed.is_err(), "a read failure must leave Retry available");
        assert!(
            owner
                .services()
                .block_on(owner.vod_is_incarnation(source.0, incarnation.clone()))
                .unwrap()
        );
        assert!(
            !owner
                .services()
                .block_on(owner.vod_is_incarnation(i64::MAX, incarnation.clone()))
                .unwrap()
        );
        // The edit commits after the UI preflight but before its details lookup.
        owner
            .services()
            .block_on(owner.services().call(move |store| {
                let mut changed = store.source(source)?.unwrap().source;
                let SourceConfig::Xtream(credentials) = &mut changed.config else {
                    unreachable!()
                };
                credentials.username = Secret::new("generated-replacement");
                store.update_source(source, &changed)
            }))
            .unwrap();
        let stale = owner
            .services()
            .block_on(owner.vod_details_attempt(key.clone(), Some(incarnation)))
            .unwrap_err();
        assert_eq!(stale.1, DetailsRecovery::PlaylistChanged);
        let missing = Key {
            source: i64::MAX,
            ..key.clone()
        };
        let missing = owner
            .services()
            .block_on(owner.vod_details_attempt(missing, None))
            .unwrap_err();
        assert_eq!(missing.1, DetailsRecovery::PlaylistChanged);
        assert!(
            matches!(listener.accept(), Err(error)
            if error.kind() == std::io::ErrorKind::WouldBlock),
            "a stale retry must not even connect to the replacement provider"
        );
        // Prove the replacement fixture is reachable for an explicit fresh selection.
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "fresh selection did not contact fixture"
                        );
                        std::thread::park_timeout(Duration::from_millis(1));
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0 && request.len() + count < 16_384);
                request.extend_from_slice(&buffer[..count]);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.contains("username=generated-replacement"));
            assert!(request.contains("action=get_series_info"));
            let body = r#"{"info":{"name":"Generated retry series"},"episodes":{}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let selected = owner.services().block_on(owner.vod_details(key));
        server.join().unwrap();
        assert!(
            selected.is_ok(),
            "an explicit fresh selection remains usable"
        );
        assert!(owner.drain_services());
    }
    #[test]
    fn a_portal_link_cannot_survive_a_concurrent_source_change() {
        use iptv_providers::{
            ContentId,
            model::{MacAddress, Source, StalkerCredentials, VodItem},
            stalker::{PortalMode, StalkerPortal, StalkerSession},
        };
        use std::{
            io::{Read, Write},
            net::TcpListener,
            rc::Rc,
        };

        for change in ["unchanged", "disable", "credentials", "delete"] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("iptv.sqlite");
            let database_key = crate::model::DatabaseKey::from_bytes([0x74; 32]);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let credentials = StalkerCredentials {
                portal_url: format!("http://{address}/c/"),
                mac: MacAddress::parse("00:1A:79:00:00:74").unwrap(),
                serial: None,
                device_id: None,
                device_id2: None,
                signature: None,
                signature2: None,
                login: None,
                password: None,
            };
            let config = SourceConfig::Stalker(credentials.clone());
            let mut store = iptv_store_sqlite::Store::open_encrypted(&path, &database_key).unwrap();
            let source = store
                .add_source(&Source {
                    name: "Generated delayed portal".into(),
                    config: config.clone(),
                })
                .unwrap();
            let movie = VodItem {
                id: ContentId::from_stored("generated-movie"),
                provider_id: Some("74".into()),
                name: "Generated delayed film".into(),
                groups: vec![],
                poster: None,
                plot: None,
                year: None,
                rating_x10: None,
                added: None,
                duration_secs: None,
                stream: StreamLocator::Stalker {
                    cmd: "ffmpeg /media/generated-movie".into(),
                    link: Default::default(),
                },
                is_series: false,
                episode_numbers: vec![],
            };
            store
                .replace_catalog(source, &[], &[], &[movie], &[])
                .unwrap();
            drop(store);
            let key = Key {
                source: source.0,
                kind: Kind::Movie,
                id: "generated-movie".into(),
            };
            let owner = Rc::new(Runtime::new(crate::Ports::new(
                directory.path().to_owned(),
                {
                    let database_key = database_key.clone();
                    move |_| Ok(database_key.clone())
                },
            )));
            owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
            owner.start_services();
            let portal = StalkerPortal::from_credentials(
                &credentials,
                &iptv_providers::stalker::endpoint_candidates(&credentials.portal_url).unwrap()[0],
                PortalMode::Simple,
            )
            .unwrap();
            owner
                .vod
                .sessions
                .lock()
                .unwrap()
                .insert(source.0, (config, StalkerSession::new(portal)));
            let details = owner.services().block_on(owner.vod_details(key.clone()));
            let details = details.unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap();
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    assert!(request.len() < 16_384);
                }
                assert!(
                    String::from_utf8(request)
                        .unwrap()
                        .contains("action=create_link")
                );
                let mut store =
                    iptv_store_sqlite::Store::open_encrypted(path, &database_key).unwrap();
                match change {
                    "disable" => {
                        let mut policy = store.source_policy(source).unwrap();
                        policy.enabled = false;
                        store.set_source_policy(source, policy).unwrap();
                    }
                    "credentials" => {
                        let mut source_data = store.source(source).unwrap().unwrap().source;
                        let SourceConfig::Stalker(credentials) = &mut source_data.config else {
                            unreachable!()
                        };
                        credentials.mac = MacAddress::parse("00:1A:79:00:00:75").unwrap();
                        store.update_source(source, &source_data).unwrap();
                    }
                    "delete" => {
                        store.delete_source(source).unwrap();
                    }
                    "unchanged" => {}
                    _ => unreachable!(),
                }
                let body =
                    format!(r#"{{"js":{{"cmd":"ffmpeg http://{address}/media/generated.ts"}}}}"#);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let result = owner
                .services()
                .block_on(owner.vod_play(details, key, false));
            server.join().unwrap();
            assert_eq!(
                result.is_err(),
                change != "unchanged",
                "source change during link resolution: {change}"
            );
            assert!(owner.drain_services());
        }
    }
    #[test]
    fn native_seasons_keep_opaque_file_commands_and_episode_coordinates() {
        let response = iptv_providers::HttpResponse::ok(
            r#"{"js":[{"id":"file-season-3","name":"Season 3","is_season":true,"cmd":"ffmpeg /media/generated-file","series":[2,4]}]}"#,
        );
        let row = iptv_providers::stalker::parse_series_rows(&response)
            .unwrap()
            .remove(0);
        let mut out = Vec::new();
        let season = row.number;
        append_stalker(&mut out, row, season, None);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0.season, 3);
        assert_eq!(out[0].0.number, 2);
        assert_eq!(out[1].2, Some(4));
        assert!(matches!(&out[1].1,
StreamLocator::Stalker{
cmd,
..}
 if cmd=="ffmpeg /media/generated-file"));
        assert_ne!(out[0].0.id, out[1].0.id);
    }
    #[test]
    fn unrecognized_lazy_rows_never_play_the_parent_command() {
        let response = iptv_providers::HttpResponse::ok(
            r#"{"js":{"data":[{"id":"unknown","name":"Generated non-episode"}]}}"#,
        );
        let row = iptv_providers::stalker::parse_series_rows(&response)
            .unwrap()
            .remove(0);
        let mut out = Vec::new();
        append_stalker(&mut out, row, 2, Some("/media/generated-parent"));
        assert!(out.is_empty());
    }
    #[test]
    fn imported_sessions_never_cross_changed_provider_credentials() {
        use iptv_providers::{
            model::{MacAddress, StalkerCredentials},
            stalker::{PortalMode, StalkerPortal, StalkerSession},
        };
        let mut credentials = StalkerCredentials {
            portal_url: "http://portal.example.test/c/".into(),
            mac: MacAddress::parse("00:1A:79:00:00:01").unwrap(),
            serial: None,
            device_id: None,
            device_id2: None,
            signature: None,
            signature2: None,
            login: None,
            password: None,
        };
        let portal = StalkerPortal::from_credentials(
            &credentials,
            "http://portal.example.test/portal.php",
            PortalMode::Simple,
        )
        .unwrap();
        let session = StalkerSession::new(portal);
        assert!(session_matches(
            &SourceConfig::Stalker(credentials.clone()),
            &session
        ));
        credentials.mac = MacAddress::parse("00:1A:79:00:00:02").unwrap();
        assert!(!session_matches(
            &SourceConfig::Stalker(credentials.clone()),
            &session
        ));
        credentials.mac = MacAddress::parse("00:1A:79:00:00:01").unwrap();
        credentials.portal_url = "http://other.example.test/c/".into();
        assert!(!session_matches(
            &SourceConfig::Stalker(credentials),
            &session
        ));
    }
}
