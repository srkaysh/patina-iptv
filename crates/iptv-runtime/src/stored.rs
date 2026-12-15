//! Native catalog and guide storage policy and orchestration.
use super::guides;
use super::imports::{Downloaded, Imported, Msg, Streams};
use super::private_files::Client as NetClient;
use super::store_service::Services;
use iptv_epg::{ChannelKey, DAY, GuideStore, Overrides, UnixTime};
#[cfg(test)]
use iptv_import::matching_fingerprint;
use iptv_import::{
    CancelToken, Decision, EpgSourceConfig, ImportError, NoProgress, RefreshPolicy, Trigger,
    decide, store_options,
};
use iptv_providers::SecretUrl;
use iptv_providers::model::{Channel, Group, SourceConfig};
use iptv_providers::xtream::{XtreamClient, xmltv_url_from_m3u};
use iptv_settings::{Settings, Target};
use iptv_store_sqlite::{
    EpgCounts, EpgFeedMeta, EpgWindow, GuideSource, ImportErrorKind, SourceId, Store, StoreError,
    StoredGuide,
};
use tokio::sync::mpsc::UnboundedSender as Sender;

/// How many days of finished programs reads of the stored guide reach:
/// as far as any guide keeps them ([`iptv_import::KEEP_PAST_MAX_DAYS`]).
/// What is stored is pruned to the longest catch-up archive
/// (`prune_before`), so a read finds no more than that.
pub fn stored_past_days() -> u32 {
    crate::model::MAX_STORED_GUIDE_PAST_DAYS
}

/// When finished programs stop being kept: [`iptv_import::keep_past_days`]
/// of the longest catch-up archive of the stored channels before `now`.
/// Replaces the `epg.keep_past` setting (#282).
pub(crate) fn prune_before(store: &Store, now: UnixTime) -> Result<UnixTime, StoreError> {
    let longest = store.longest_catchup_days(iptv_providers::m3u::DEFAULT_CATCHUP_WINDOW_DAYS)?;
    let keep = iptv_import::keep_past_days(longest);
    Ok(now.saturating_sub(i64::from(keep).saturating_mul(DAY)))
}

/// The guides' storage options ([`store_options`]: descriptions where the
/// host keeps the guide on disk, finished programs up to the most any
/// guide keeps).
pub fn with_storage(mut configs: Vec<EpgSourceConfig>) -> Vec<EpgSourceConfig> {
    let store = store_options();
    for c in &mut configs {
        c.store = store;
    }
    configs
}

pub(crate) use super::store_service::catalog_in;
#[cfg(test)]
use super::store_service::guide_snapshot;
pub use crate::state::Matching;

/// A stored source's live groups and channels, in provider order.
pub(crate) fn catalog(
    services: &Services,
    source: SourceId,
) -> Result<(Vec<Group>, Vec<Channel>), StoreError> {
    services.blocking_read(move |store| catalog_in(store, source))
}

/// What is stored about `source`'s guide.
pub(crate) fn guide_state(services: &Services, source: SourceId) -> Option<StoredGuide> {
    match services.blocking_read(move |store| store.epg_guide(source)) {
        Ok(guide) => guide,
        Err(e) => {
            log::warn!("iptv data: stored guide state: {e}");
            None
        }
    }
}

/// The part of `source`'s stored guide a schedule shown at `now` holds
/// (`pages::window`: the last day on; older days are paged in), without
/// descriptions; `None` when nothing is stored.
pub(crate) fn load_guide(
    services: &Services,
    source: SourceId,
    now: UnixTime,
) -> Option<GuideStore> {
    let window = super::paging::window(now, stored_past_days());
    let window = EpgWindow {
        from: window.loaded_from,
        ..EpgWindow::from(0, 0)
    };
    read_guide(services, source, &window)
}

/// [`load_guide`] for a read that restores the screen: an error when the
/// store cannot be read, so that the guide on screen is not replaced by
/// an empty one.
pub(crate) fn try_load_guide(
    services: &Services,
    source: SourceId,
    now: UnixTime,
) -> Result<GuideStore, StoreError> {
    let window = super::paging::window(now, stored_past_days());
    let window = EpgWindow {
        from: window.loaded_from,
        ..EpgWindow::from(0, 0)
    };
    services.blocking_read(move |store| store.load_epg(source, &window))
}

/// `window` of `source`'s stored guide; `None` when nothing is stored.
pub(crate) fn read_guide(
    services: &Services,
    source: SourceId,
    window: &EpgWindow<'_>,
) -> Option<GuideStore> {
    let (from, to, descriptions) = (window.from, window.to, window.descriptions);
    let keys = window.keys.map(<[ChannelKey]>::to_vec);
    match services.blocking_read(move |store| {
        store.load_epg(
            source,
            &EpgWindow {
                from,
                to,
                keys: keys.as_deref(),
                descriptions,
            },
        )
    }) {
        Ok(guide) if guide.bound_count() > 0 => Some(guide),
        Ok(_) => None,
        Err(e) => {
            log::warn!("iptv data: stored guide: {e}");
            None
        }
    }
}

/// The download configs of `sources` (those switched on), with the storage
/// settings of now (a stored config has those it was fetched with).
pub fn configs(sources: &[GuideSource]) -> Vec<EpgSourceConfig> {
    let template = EpgSourceConfig::new(iptv_epg::FeedId(0), SecretUrl::new(""));
    let template = with_storage(vec![template]).remove(0);
    guides::configs_of(sources, &template)
}

/// The XMLTV endpoint derived from a configured Xtream account may use that
/// account's explicit origin, including when the M3U header repeats the URL.
pub fn configs_for(sources: &[GuideSource], source: &SourceConfig) -> Vec<EpgSourceConfig> {
    let mut configs = configs(sources);
    let explicit = match source {
        SourceConfig::Xtream(credentials) => XtreamClient::from_credentials(credentials)
            .ok()
            .map(|client| SecretUrl::new(client.xmltv_url())),
        SourceConfig::M3u(config) => xmltv_url_from_m3u(config.location.expose()),
        _ => None,
    };
    if let Some(explicit) = explicit {
        for cfg in &mut configs {
            if cfg.url == explicit {
                cfg.content_supplied = false;
            }
        }
    }
    configs
}

/// What a guide check decides from: the stored guide's state, the guides
/// to download (see [`configs_from_sources`]), and what matching reads.
pub(crate) struct GuideInputs {
    pub state: Option<StoredGuide>,
    pub guides: Vec<EpgSourceConfig>,
    pub groups: Vec<Group>,
    pub channels: Vec<Channel>,
    pub overrides: Overrides,
}

impl GuideInputs {
    pub fn matching(&self) -> Matching<'_> {
        Matching {
            channels: &self.channels,
            overrides: &self.overrides,
        }
    }
}

/// Reads [`GuideInputs`] of `source` in one request to the store. Any part
/// that cannot be read fails the whole: a missing part must not be taken
/// for "no guide configured" (which deletes the stored guide), "never
/// downloaded" or "no guide chosen by hand" (which matches it wrongly).
pub(crate) fn guide_inputs(
    services: &Services,
    source: SourceId,
) -> Result<GuideInputs, StoreError> {
    let (state, sources, config, (groups, channels), overrides) =
        services.blocking_read(move |store| {
            Ok((
                store.epg_guide(source)?,
                store.guide_sources(source)?,
                store.source(source)?.map(|stored| stored.source.config),
                catalog_in(store, source)?,
                overrides_in(store, source)?,
            ))
        })?;
    Ok(GuideInputs {
        guides: configs_from_sources(&sources, state.as_ref(), config.as_ref()),
        state,
        groups,
        channels,
        overrides,
    })
}

/// A stored source's channels and guide choices, for a download whose
/// guides the caller names.
pub(crate) fn matching_inputs(
    services: &Services,
    source: SourceId,
) -> Result<(Vec<Group>, Vec<Channel>, Overrides), StoreError> {
    services.blocking_read(move |store| {
        let (groups, channels) = catalog_in(store, source)?;
        Ok((groups, channels, overrides_in(store, source)?))
    })
}

pub(crate) fn configs_from_sources(
    sources: &[GuideSource],
    state: Option<&StoredGuide>,
    source: Option<&iptv_providers::model::SourceConfig>,
) -> Vec<EpgSourceConfig> {
    if sources.is_empty() {
        let stored = state.map(StoredGuide::configs).unwrap_or_default();
        return with_storage(stored);
    }
    match source {
        Some(source) => configs_for(sources, source),
        None => configs(sources),
    }
}

/// The channels of `source` whose guide the user chose by hand.
pub(crate) fn overrides(services: &Services, source: SourceId) -> Result<Overrides, StoreError> {
    services.blocking_read(move |store| overrides_in(store, source))
}

/// [`overrides`] from an open store.
pub(crate) fn overrides_in(store: &Store, source: SourceId) -> Result<Overrides, StoreError> {
    Ok(store
        .epg_overrides(source)?
        .into_iter()
        .map(|(id, epg)| (ChannelKey::new(id.as_str()), epg.to_override()))
        .collect())
}

/// Whether to download the guide again (the `epg.update_*` settings).
pub(crate) fn plan_with(
    settings: &Settings,
    trigger: Trigger,
    configs: &[EpgSourceConfig],
    matching: Matching<'_>,
    stored: Option<&StoredGuide>,
    now: UnixTime,
) -> Decision {
    let state = stored.map(StoredGuide::refresh_state);
    let fingerprint = matching.fingerprint();
    decide(
        &RefreshPolicy::from_settings(settings, &Target::Global),
        trigger,
        configs,
        fingerprint,
        state.as_ref(),
        now,
    )
}

/// When to look at `source`'s guide again: when the policy will want it
/// (stale, running out, after a back-off), `None` when only a request or a
/// restart would. An error when the stored guide's state cannot be read:
/// the answer is then unknown, not "never downloaded".
pub(crate) fn next_check(
    services: &Services,
    source: SourceId,
    configs: &[EpgSourceConfig],
    matching: Matching<'_>,
    now: UnixTime,
) -> Result<Option<UnixTime>, StoreError> {
    let stored = services.blocking_read(move |store| store.epg_guide(source))?;
    Ok(check_at(
        plan_with(
            &services.settings(),
            Trigger::Timer,
            configs,
            matching,
            stored.as_ref(),
            now,
        ),
        now,
    ))
}

/// Guide work could not read the store, so it cannot tell when to look
/// again: with automatic updates it asks to look again later
/// ([`retry_check`]); otherwise it stays silent, and what its caller owed
/// before stays owed. A source that is gone asks for nothing.
pub(crate) fn unreadable(
    services: &Services,
    tx: &Sender<Msg>,
    source: SourceId,
    now: UnixTime,
    error: &StoreError,
) {
    log::warn!("iptv data: the stored guide cannot be read: {error}");
    if !matches!(error, StoreError::SourceNotFound(_)) {
        retry_check(services, tx, source, now);
    }
}

/// Retain automatic checks after a transient storage/worker failure.
pub(crate) fn retry_check(services: &Services, tx: &Sender<Msg>, source: SourceId, now: UnixTime) {
    if RefreshPolicy::from_settings(&services.settings(), &Target::Global)
        .interval
        .is_some()
    {
        let _ = tx.send(Msg::NextCheck {
            source,
            at: now + RETRY_DUE,
        });
    }
}

/// The time a guide check is due after `decision`.
pub fn check_at(decision: Decision, now: UnixTime) -> Option<UnixTime> {
    match decision {
        Decision::Keep { next_check } => next_check,
        Decision::Backoff { retry_at } => Some(retry_at),
        // Still due (the download was canceled or not recorded): later.
        Decision::Refresh(_) => Some(now + RETRY_DUE),
        Decision::Discard => None,
    }
}

/// How long a check that is still due waits.
pub(crate) const RETRY_DUE: i64 = 3600;

/// Replaces `source`'s stored guide with `guide` (the feeds that loaded)
/// and drops programs older than the longest catch-up archive wants
/// ([`prune_before`]). A feed that failed
/// is recorded, so automatic refreshes back off; each feed's result is
/// kept for the guide sources screen.
///
/// Not when one of `stops` was canceled ([`Stops`]).
pub(crate) fn replace(
    services: &Services,
    source: SourceId,
    mut guide: Downloaded,
    configs: &[EpgSourceConfig],
    matching: Matching<'_>,
    now: UnixTime,
    stops: &[&CancelToken],
) -> Result<EpgCounts, StoreError> {
    let feeds = EpgFeedMeta::from_import(&guide.import, configs, now);
    let fingerprint = matching.fingerprint();
    let stops = Stops::of(stops);
    services.blocking(move |store| {
        if stops.superseded() {
            return Err(StoreError::Unavailable("the guide download was superseded"));
        }
        let import = &guide.import;

        let counts = store.replace_epg(source, &mut guide.stage, import, &feeds, fingerprint)?;
        let results: Vec<_> = import
            .sources
            .iter()
            .map(|o| (o.id, o.result.as_ref().err().map(error_kind)))
            .collect();
        store.record_epg_feed_results(source, &results)?;

        let pruned = store.prune_epg(prune_before(store, now)?)?;
        if let Some(Err(e)) = import
            .sources
            .iter()
            .map(|o| &o.result)
            .find(|r| r.is_err())
        {
            store.record_epg_failure(source, error_kind(e))?;
        }
        log::info!(
            "iptv data: stored the guide of source {}: {} channels, {} programs ({pruned} old ones pruned)",
            source.0,
            counts.bindings,
            counts.programs
        );
        Ok(counts)
    })
}

/// [`replace`], where the host keeps the store: the replacement runs in
/// slices on a publish copy (`publish.rs`), the same writes before and
/// after it in the same order. Natively it is [`replace`] itself.
pub(crate) async fn replace_published(
    services: &Services,
    source: SourceId,
    guide: Downloaded,
    configs: &[EpgSourceConfig],
    matching: Matching<'_>,
    now: UnixTime,
    stops: &[&CancelToken],
) -> Result<EpgCounts, StoreError> {
    if services.ports().store_host.is_none() {
        return replace(services, source, guide, configs, matching, now, stops);
    }
    services
        .publish(GuidePublish::new(
            source,
            guide,
            configs,
            matching.fingerprint(),
            now,
            Stops::of(stops),
        ))
        .await
}

/// A guide replacement as a sliced publish ([`replace_published`]).
pub(crate) struct GuidePublish {
    source: SourceId,
    feeds: Vec<EpgFeedMeta>,
    fingerprint: u64,
    input: Option<(iptv_import::EpgImport, iptv_store_sqlite::EpgStage)>,
    results: Vec<(iptv_epg::FeedId, Option<ImportErrorKind>)>,
    first_error: Option<ImportErrorKind>,
    /// Finished programs are pruned from it ([`prune_before`]).
    now: UnixTime,
    stops: Stops,
    running: crate::publish::Replacing<iptv_store_sqlite::EpgReplacement<'static, Store>>,
}

impl GuidePublish {
    pub(crate) fn new(
        source: SourceId,
        guide: Downloaded,
        configs: &[EpgSourceConfig],
        fingerprint: u64,
        now: UnixTime,
        stops: Stops,
    ) -> Self {
        let Downloaded { import, stage } = guide;
        let results: Vec<_> = import
            .sources
            .iter()
            .map(|outcome| (outcome.id, outcome.result.as_ref().err().map(error_kind)))
            .collect();
        Self {
            source,
            feeds: EpgFeedMeta::from_import(&import, configs, now),
            fingerprint,
            first_error: results.iter().find_map(|(_, error)| *error),
            input: Some((import, stage)),
            results,
            now,
            stops,
            running: crate::publish::Replacing::Idle,
        }
    }
}

impl crate::publish::Publish for GuidePublish {
    type Output = EpgCounts;

    fn prepare(&mut self, _live: &mut Store) -> Result<(), StoreError> {
        if self.stops.superseded() {
            return Err(StoreError::Unavailable("the guide download was superseded"));
        }
        Ok(())
    }

    fn start(&mut self, copy: Store) -> Result<(), StoreError> {
        let (import, stage) = self
            .input
            .take()
            .ok_or(StoreError::Unavailable("the guide publish started twice"))?;
        self.running =
            crate::publish::Replacing::Stepping(iptv_store_sqlite::EpgReplacement::with_stage(
                copy,
                self.source,
                stage,
                std::borrow::Cow::Owned(import),
                std::mem::take(&mut self.feeds),
                self.fingerprint,
            )?);
        Ok(())
    }

    fn step(&mut self, rows: u32) -> Result<bool, StoreError> {
        self.running.step(rows)
    }

    fn take_copy(&mut self) -> Option<Store> {
        self.running.take_copy()
    }

    fn finish(self: Box<Self>, live: &mut Store) -> Result<EpgCounts, StoreError> {
        let source = self.source;
        let counts = self
            .running
            .done()
            .ok_or(StoreError::Unavailable("the guide publish did not finish"))?;
        live.record_epg_feed_results(source, &self.results)?;
        let pruned = live.prune_epg(prune_before(live, self.now)?)?;
        if let Some(kind) = self.first_error {
            live.record_epg_failure(source, kind)?;
        }
        log::info!(
            "iptv data: stored the guide of source {}: {} channels, {} programs ({pruned} old ones pruned)",
            source.0,
            counts.bindings,
            counts.programs
        );
        Ok(counts)
    }

    /// A guide action or newer work superseded it after `prepare`
    /// ([`Stops`]): the copy must not replace a guide decided since.
    fn canceled(&self) -> bool {
        self.stops.superseded()
    }
}

/// What ends guide work's right to write its result: the tokens that stop
/// it, looked at again on the store's writer. Work is superseded when a
/// guide action revoked it or newer work replaced it; the writer runs its
/// write in order with those of what superseded it (a deletion, a new
/// match, a newer guide), so a result that was still wanted when its
/// worker last looked cannot land after them: a download cannot put back
/// a deleted guide, a failure cannot note an error on it, and a discard
/// decided from older guide sources cannot delete a newer guide.
pub(crate) struct Stops(Vec<CancelToken>);

impl Stops {
    pub(crate) fn of(stops: &[&CancelToken]) -> Self {
        Self(stops.iter().map(|stop| (*stop).clone()).collect())
    }

    pub(crate) fn superseded(&self) -> bool {
        self.0.iter().any(CancelToken::is_canceled)
    }
}

/// Notes a failed guide download (every source in `configs` failed); the
/// stored guide stays. Not when one of `stops` was canceled ([`Stops`]).
pub(crate) fn record_failure(
    services: &Services,
    source: SourceId,
    error: &ImportError,
    configs: &[EpgSourceConfig],
    stops: &[&CancelToken],
) {
    record_failure_kind(services, source, error_kind(error), configs, stops);
}

/// Notes that the guide could not be downloaded because the network
/// client could not be set up: no source in `configs` was reached, which
/// the refresh policy treats as a network failure of each (it backs off
/// and tries again, as after a failed download).
pub(crate) fn record_client_failure(
    services: &Services,
    source: SourceId,
    configs: &[EpgSourceConfig],
    stops: &[&CancelToken],
) {
    record_failure_kind(services, source, ImportErrorKind::Network, configs, stops);
}

fn record_failure_kind(
    services: &Services,
    source: SourceId,
    kind: ImportErrorKind,
    configs: &[EpgSourceConfig],
    stops: &[&CancelToken],
) {
    let results: Vec<_> = configs.iter().map(|c| (c.id, Some(kind))).collect();
    let stops = Stops::of(stops);
    let recorded = services.blocking(move |s| {
        if stops.superseded() {
            return Ok(());
        }
        s.record_epg_failure(source, kind)?;
        s.record_epg_feed_results(source, &results)
    });
    if let Err(e) = recorded {
        log::warn!("iptv data: could not record the guide failure: {e}");
    }
}

/// Deletes `source`'s stored guide (no guide is configured any more). Not
/// when one of `stops` was canceled ([`Stops`]).
pub(crate) fn discard(services: &Services, source: SourceId, stops: &[&CancelToken]) {
    let stops = Stops::of(stops);
    let deleted = services.blocking(move |store| {
        if stops.superseded() {
            return Ok(false);
        }
        store.delete_epg(source)
    });
    match deleted {
        Ok(true) => log::info!("iptv data: no guide configured; deleted the stored one"),
        Ok(false) => {}
        Err(e) => log::warn!("iptv data: could not delete the stored guide: {e}"),
    }
}
pub(crate) async fn download_now(
    services: &Services,
    source: SourceId,
    guides: Vec<EpgSourceConfig>,
    tx: &Sender<Msg>,
    cancel: &CancelToken,
) {
    let now = crate::time::now_unix();
    let (groups, channels, overrides) = match matching_inputs(services, source) {
        Ok(inputs) => inputs,
        Err(e) => {
            unreadable(services, tx, source, now, &e);
            return;
        }
    };
    let matching = Matching {
        channels: &channels,
        overrides: &overrides,
    };
    log::info!("iptv data: downloading the guide (asked for)");
    match NetClient::new(services) {
        Ok(net) => {
            let result = super::imports::download_guide(
                &net,
                Some(source),
                &guides,
                matching,
                now,
                &mut NoProgress,
                cancel,
                None,
            )
            .await;
            match result {
                Ok(import) => {
                    let stops = [cancel];
                    let guide = super::imports::keep_guide(
                        services, source, import, &guides, matching, now, &stops,
                    )
                    .await;
                    let _ = tx.send(Msg::Guide(Box::new(Imported {
                        groups,
                        channels: channels.clone(),
                        playback: Streams::Current,
                        guide,
                        now,
                        source,
                        resume: false,
                        #[cfg(feature = "test-support")]
                        fresh_playlist: false,
                    })));
                }
                Err(ImportError::Canceled) => {}
                // Superseded as it failed: the failure is not the guide's
                // state any more (the guide may just have been deleted).
                Err(_) if cancel.is_canceled() => {}
                Err(e) => {
                    log::warn!("iptv data: guide: {e}");
                    record_failure(services, source, &e, &guides, &[cancel]);
                }
            }
        }
        Err(e) => log::warn!("iptv data: network client setup failed: {e}"),
    }
    super::imports::send_next_check(services, tx, source, &guides, matching);
}

/// The stored kind of a failed import (kind only: no URL, no body).
pub fn error_kind(error: &ImportError) -> ImportErrorKind {
    match error {
        ImportError::InvalidConfig(_) => ImportErrorKind::InvalidConfig,
        ImportError::Canceled => ImportErrorKind::Canceled,
        ImportError::Network { .. } => ImportErrorKind::Network,
        ImportError::HttpStatus { .. } => ImportErrorKind::HttpStatus,
        ImportError::Auth { .. } => ImportErrorKind::AccountRejected,
        ImportError::Parse { .. } | ImportError::Limit { .. } => ImportErrorKind::InvalidBody,
        ImportError::Portal { .. } | ImportError::Empty { .. } | ImportError::Storage(_) => {
            ImportErrorKind::Other
        }
    }
}

/// `data.rs` put `source`'s schedule on screen.
pub fn note_shown(owner: &super::Runtime, source: Option<SourceId>) {
    owner.catalog.set_shown_source(source);
}

pub use crate::model::{GuideStatus, SourceLine};

/// The status of the guide on screen (one indexed read of the store).
pub fn guide_status(owner: &super::Runtime) -> GuideStatus {
    let sources = shown_sources(owner);
    if sources.is_empty() {
        return if owner.imports.status.with(|status| status.borrow().combined) {
            GuideStatus::Empty
        } else {
            GuideStatus::NoSource
        };
    }
    if sources.iter().any(|&s| updating(owner, s)) {
        return GuideStatus::Updating;
    }
    let mut updated = None;
    let mut channels = 0;
    for source in sources {
        match status_of(cached_guide_state(owner, source).as_ref()) {
            failed @ GuideStatus::Failed { .. } => return failed,
            GuideStatus::Updated { at, channels: n } => {
                updated = Some(updated.map_or(at, |old: i64| old.min(at)));
                channels += n;
            }
            _ => {}
        }
    }
    updated.map_or(GuideStatus::Empty, |at| GuideStatus::Updated {
        at,
        channels,
    })
}

/// Individual mode has one guide owner; aggregate commands cover every
/// enabled source, with failures and feeds still managed per playlist.
pub fn shown_sources(owner: &super::Runtime) -> Vec<SourceId> {
    if let Some(source) = owner.catalog.shown_source() {
        return vec![source];
    }
    owner.imports.status.with(|status| {
        let status = status.borrow();
        if status.combined {
            status.enabled.clone()
        } else {
            Vec::new()
        }
    })
}

/// The source whose guide is on screen.
pub fn shown(owner: &super::Runtime) -> Option<SourceId> {
    owner.catalog.shown_source()
}

/// An update of `source`'s guide asked for by hand is running, or one a
/// guide action superseded still unwinds.
pub fn updating(owner: &super::Runtime, source: SourceId) -> bool {
    owner
        .imports
        .updating
        .with(|u| u.borrow().iter().any(|(id, _)| *id == source))
}

/// An update of `source`'s guide runs that nothing superseded: another
/// request for one joins it. One that a guide action revoked (a channel's
/// guide chosen, the guide data deleted) downloads nothing any more, and
/// a request made while it unwinds needs an update of its own.
pub fn update_current(owner: &super::Runtime, source: SourceId, revision: u64) -> bool {
    owner.imports.updating.with(|u| {
        u.borrow().iter().any(|(id, job)| {
            *id == source
                && job
                    .guide_source_read
                    .get()
                    .is_some_and(|read| read.includes(revision))
                && super::library::import_is_current(owner, source, job)
        })
    })
}

/// The updates of `source` that a guide action superseded and that have
/// not unwound yet.
pub fn unwinding_updates(
    owner: &super::Runtime,
    source: SourceId,
) -> Vec<super::library::ImportCompletion> {
    owner.imports.updating.with(|u| {
        u.borrow()
            .iter()
            .filter(|(id, job)| {
                *id == source && !super::library::import_is_current(owner, source, job)
            })
            .map(|(_, job)| job.clone())
            .collect()
    })
}

pub fn begin_update(
    owner: &super::Runtime,
    source: SourceId,
    job: &super::library::ImportCompletion,
) {
    owner
        .imports
        .updating
        .with(|u| u.borrow_mut().push((source, job.clone())));
}

pub fn end_update(
    owner: &super::Runtime,
    source: SourceId,
    job: &super::library::ImportCompletion,
) {
    owner.imports.updating.with(|u| {
        u.borrow_mut()
            .retain(|(id, other)| *id != source || !std::rc::Rc::ptr_eq(other, job))
    });
}

/// `source`'s guide sources in order, each with its last result (one
/// short read of the store).
pub fn source_lines(owner: &super::Runtime, source: SourceId) -> Vec<SourceLine> {
    owner.imports.status.with(|status| {
        status
            .borrow()
            .lines
            .get(&source)
            .cloned()
            .unwrap_or_default()
    })
}

/// Guide sources already configured on other playlists whose HTTP(S) URL is not
/// yet on `source`, deduplicated by URL in playlist order.
pub fn reusable_guide_sources(
    owner: &super::Runtime,
    source: SourceId,
) -> Vec<iptv_library::ReusableGuideSource> {
    let playlists: Vec<(SourceId, String)> = super::library::playlists(owner)
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    owner.imports.status.with(|status| {
        let status = status.borrow();
        collect_reusable_guide_sources(source, &playlists, &status.lines)
    })
}

fn collect_reusable_guide_sources(
    source: SourceId,
    playlists: &[(SourceId, String)],
    lines_by_source: &std::collections::BTreeMap<SourceId, Vec<SourceLine>>,
) -> Vec<iptv_library::ReusableGuideSource> {
    let existing: std::collections::HashSet<&str> = lines_by_source
        .get(&source)
        .into_iter()
        .flatten()
        .map(|line| line.source.url.expose().trim())
        .collect();
    let mut by_url: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<iptv_library::ReusableGuideSource> = Vec::new();
    for (playlist_id, playlist_name) in playlists {
        if *playlist_id == source {
            continue;
        }
        let Some(lines) = lines_by_source.get(playlist_id) else {
            continue;
        };
        for line in lines {
            let raw = line.source.url.expose().trim();
            let is_http = raw.len() >= 7
                && (raw[..7].eq_ignore_ascii_case("http://")
                    || (raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://")));
            if !is_http || existing.contains(raw) {
                continue;
            }
            let non_empty_name = line
                .source
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            if let Some(&idx) = by_url.get(raw) {
                let entry = &mut out[idx];
                if entry.name.is_none() && non_empty_name.is_some() {
                    entry.name = non_empty_name;
                }
                if !entry.playlists.contains(playlist_name) {
                    entry.playlists.push(playlist_name.clone());
                }
            } else {
                by_url.insert(raw.to_owned(), out.len());
                out.push(iptv_library::ReusableGuideSource {
                    url: SecretUrl::new(raw),
                    name: non_empty_name,
                    playlists: vec![playlist_name.clone()],
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod reusable_tests {
    use super::*;
    use iptv_epg::FeedId;
    use std::collections::BTreeMap;

    fn line(feed: u32, url: &str, name: Option<&str>) -> SourceLine {
        SourceLine {
            source: GuideSource {
                feed: FeedId(feed),
                provider_index: None,
                url: SecretUrl::new(url),
                name: name.map(str::to_owned),
                enabled: true,
                shift_minutes: 0,
            },
            result: None,
        }
    }

    #[test]
    fn deduplicates_http_sources_skips_local_or_existing_and_backfills_name() {
        let playlists = vec![
            (SourceId(1), "Alpha".to_owned()),
            (SourceId(2), "Beta".to_owned()),
            (SourceId(3), "Gamma".to_owned()),
        ];
        let mut lines = BTreeMap::new();
        lines.insert(
            SourceId(1),
            vec![
                line(1, "  http://shared.example.test/g.xml  ", Some("   ")),
                line(2, "file:///synthetic/local.xml", Some("Local")),
                line(3, "   ", None),
                line(
                    4,
                    "https://already.example.test/on-gamma.xml",
                    Some("Owned"),
                ),
            ],
        );
        lines.insert(
            SourceId(2),
            vec![line(
                1,
                "http://shared.example.test/g.xml",
                Some("Shared Guide"),
            )],
        );
        lines.insert(
            SourceId(3),
            vec![line(1, "https://already.example.test/on-gamma.xml", None)],
        );

        let reusable = collect_reusable_guide_sources(SourceId(3), &playlists, &lines);
        assert_eq!(reusable.len(), 1);
        assert_eq!(reusable[0].url.expose(), "http://shared.example.test/g.xml");
        assert_eq!(reusable[0].name.as_deref(), Some("Shared Guide"));
        assert_eq!(reusable[0].playlists, vec!["Alpha", "Beta"]);
    }
}

pub fn status_of(stored: Option<&iptv_library::GuideSnapshot>) -> GuideStatus {
    GuideStatus::from_snapshot(stored)
}

pub fn cached_guide_state(
    owner: &super::Runtime,
    source: SourceId,
) -> Option<iptv_library::GuideSnapshot> {
    owner.imports.status.with(|status| {
        status
            .borrow()
            .guides
            .get(&source)
            .map(|guide| guide.summary.clone())
    })
}

pub(crate) fn guide_edit_revision(owner: &super::Runtime, source: SourceId) -> u64 {
    owner
        .imports
        .edits
        .borrow()
        .get(&source)
        .copied()
        .unwrap_or(0)
}

pub fn next_guide_edit(owner: &super::Runtime, source: SourceId) -> u64 {
    owner.imports.edits.with(|edits| {
        let mut edits = edits.borrow_mut();
        let generation = edits.entry(source).or_default();
        *generation += 1;
        *generation
    })
}

pub fn guide_edit_is_current(owner: &super::Runtime, source: SourceId, generation: u64) -> bool {
    owner
        .imports
        .edits
        .with(|edits| edits.borrow().get(&source) == Some(&generation))
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use iptv_epg::StoreOptions;
    use iptv_import::RefreshReason;
    use iptv_settings::Value;
    use iptv_store_sqlite::StoredEpgFeed;

    use super::*;

    const NOW: UnixTime = 1_800_000_000;

    /// The download configs under the default settings.
    fn configs(sources: &[GuideSource]) -> Vec<EpgSourceConfig> {
        super::configs(sources)
    }

    /// The refresh decision under the default settings.
    fn plan(
        trigger: Trigger,
        configs: &[EpgSourceConfig],
        matching: Matching<'_>,
        stored: Option<&StoredGuide>,
        now: UnixTime,
    ) -> Decision {
        plan_with(&Settings::new(), trigger, configs, matching, stored, now)
    }

    #[test]
    fn guide_edits_debounce_within_a_source_without_canceling_other_sources() {
        let owner = super::super::Runtime::default();
        let a = SourceId(9001);
        let b = SourceId(9002);
        let first_a = next_guide_edit(&owner, a);
        let first_b = next_guide_edit(&owner, b);
        assert!(guide_edit_is_current(&owner, a, first_a));
        assert!(guide_edit_is_current(&owner, b, first_b));
        let second_a = next_guide_edit(&owner, a);
        assert!(!guide_edit_is_current(&owner, a, first_a));
        assert!(guide_edit_is_current(&owner, a, second_a));
        assert!(guide_edit_is_current(&owner, b, first_b));
    }

    /// A playlist's guide sources: the provider's own `xmltv.php`, after a
    /// guide the user typed when there is one.
    fn sources(typed: bool) -> Vec<GuideSource> {
        let user = typed.then(|| {
            guides::user_source(
                guides::FIRST_USER_FEED,
                SecretUrl::new("http://typed.example.test/guide.xml".to_owned()),
                None,
            )
        });
        let provider = [SecretUrl::new(
            "http://guide.example.test/xmltv.php".to_owned(),
        )];
        guides::sync_provider(&user.into_iter().collect::<Vec<_>>(), &provider).unwrap()
    }

    #[test]
    fn an_xtream_m3u_header_only_trusts_the_exact_derived_guide() {
        let source = SourceConfig::M3u(iptv_providers::model::M3uSourceConfig {
            location: SecretUrl::new(
                "http://panel.example.test/get.php?username=demo&password=sample&type=m3u",
            ),
            user_agent: None,
            referrer: None,
            origin: None,
        });
        let urls = [
            SecretUrl::new("http://panel.example.test/xmltv.php?username=demo&password=sample"),
            SecretUrl::new("http://panel.example.test/other.xml"),
        ];
        let sources = guides::sync_provider(&[], &urls).unwrap();
        let configs = configs_for(&sources, &source);
        assert!(!configs[0].content_supplied);
        assert!(configs[1].content_supplied);
    }

    fn none() -> Overrides {
        Overrides::default()
    }

    fn nothing(overrides: &Overrides) -> Matching<'_> {
        Matching {
            channels: &[],
            overrides,
        }
    }

    /// What the store holds after a refresh of `feeds` an hour ago.
    fn stored(feeds: &[EpgSourceConfig]) -> StoredGuide {
        StoredGuide {
            replaced_at: Some(NOW - 3600),
            attempted_at: Some(NOW - 3600),
            last_error: None,
            match_fingerprint: Some(matching_fingerprint(&[], &Overrides::default())),
            bound_channels: 10,
            ends_at: Some(NOW + 3 * DAY),
            feeds: feeds
                .iter()
                .map(|config| StoredEpgFeed {
                    meta: EpgFeedMeta {
                        config: config.clone(),
                        fetched_at: NOW - 3600,
                        etag: None,
                        last_modified: None,
                        bytes: 1,
                    },
                    channel_count: 10,
                    program_count: 100,
                })
                .collect(),
        }
    }

    #[test]
    fn a_fresh_stored_guide_is_kept_at_startup() {
        for typed in [false, true] {
            let guides = configs(&sources(typed));
            let stored = stored(&guides);
            let o = none();
            assert!(matches!(
                plan(
                    Trigger::Startup,
                    &configs(&sources(typed)),
                    nothing(&o),
                    Some(&stored),
                    NOW
                ),
                Decision::Keep { .. }
            ));
        }
    }

    #[test]
    fn a_v5_arrangement_keeps_its_stored_feeds() {
        // As a v5 build stored a typed guide (feed 1, priority 1000) and an
        // Xtream source's own (feed 2, priority 0).
        let c = configs(&sources(true));
        assert_eq!(
            c.iter().map(|c| (c.id.0, c.priority)).collect::<Vec<_>>(),
            [(1, 1000), (2, 0)]
        );
    }

    #[test]
    fn changed_guide_sources_download_the_guide_again() {
        let stored = stored(&configs(&sources(true)));
        let o = none();
        let edits = [
            guides::Edit::SetEnabled(guides::FIRST_USER_FEED, false),
            guides::Edit::Remove(guides::FIRST_USER_FEED),
            guides::Edit::Move(iptv_epg::FeedId(2), -1),
            guides::Edit::Shift(iptv_epg::FeedId(2), 60),
            guides::Edit::Add {
                url: SecretUrl::new("http://more.example.test/g.xml".to_owned()),
                name: None,
            },
        ];
        for edit in edits {
            let edited = guides::apply(&sources(true), &edit).unwrap().unwrap();
            assert_eq!(
                plan(
                    Trigger::Timer,
                    &configs(&edited),
                    nothing(&o),
                    Some(&stored),
                    NOW
                ),
                Decision::Refresh(RefreshReason::FeedsChanged),
                "{edit:?}"
            );
        }
        // A new name changes no download.
        let renamed = guides::apply(
            &sources(true),
            &guides::Edit::Rename(guides::FIRST_USER_FEED, Some("Mine".into())),
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            plan(
                Trigger::Timer,
                &configs(&renamed),
                nothing(&o),
                Some(&stored),
                NOW
            ),
            Decision::Keep { .. }
        ));
    }

    #[test]
    fn a_guide_chosen_by_hand_is_matched_again() {
        let guides = configs(&sources(false));
        let stored = stored(&guides);
        let mut o = none();
        o.insert(ChannelKey::new("c1"), iptv_epg::Override::NoEpg);
        assert_eq!(
            plan(Trigger::Timer, &guides, nothing(&o), Some(&stored), NOW),
            Decision::Refresh(RefreshReason::ChannelsChanged)
        );
    }

    #[test]
    fn a_new_source_downloads_its_guide() {
        let o = none();
        assert_eq!(
            plan(
                Trigger::PlaylistChanged,
                &configs(&sources(false)),
                nothing(&o),
                None,
                NOW
            ),
            Decision::Refresh(RefreshReason::NeverFetched)
        );
    }

    #[test]
    fn the_next_check_is_when_the_guide_gets_stale_or_runs_short() {
        let guides = configs(&sources(false));
        let mut stored = stored(&guides);
        let o = none();
        let next = |s: &StoredGuide| {
            check_at(
                plan(Trigger::Timer, &guides, nothing(&o), Some(s), NOW),
                NOW,
            )
        };
        // Fetched an hour ago, programs for 3 days: stale in 23 h.
        assert_eq!(next(&stored), Some(NOW - 3600 + DAY));
        // Programs end in 20 h: 12 h before they run out.
        stored.ends_at = Some(NOW + 20 * 3600);
        assert_eq!(next(&stored), Some(NOW + 8 * 3600));
        // A failed attempt 10 min ago: retry an hour after it.
        stored.last_error = Some(ImportErrorKind::Network);
        stored.attempted_at = Some(NOW - 600);
        assert_eq!(next(&stored), Some(NOW + 3000));
        // No guide configured any more: no checks.
        assert_eq!(
            check_at(
                plan(Trigger::Timer, &[], nothing(&o), Some(&stored), NOW),
                NOW
            ),
            None
        );
    }

    #[test]
    fn the_refresh_follows_the_update_settings() {
        let guides = configs(&sources(false));
        let mut old = stored(&guides);
        old.replaced_at = Some(NOW - DAY);
        let fresh = stored(&guides);
        let o = none();
        let decide = |s: &Settings, trigger, stored: &StoredGuide| {
            plan_with(s, trigger, &guides, nothing(&o), Some(stored), NOW)
        };
        let mut s = Settings::new();
        assert!(matches!(
            decide(&s, Trigger::Startup, &old),
            Decision::Refresh(RefreshReason::Stale { .. })
        ));
        assert_eq!(
            decide(&s, Trigger::PlaylistChanged, &fresh),
            Decision::Refresh(RefreshReason::PlaylistChanged)
        );
        // The retired switches no longer hold a refresh back (#282).
        s.set("epg.update_on_start", Value::Bool(false)).unwrap();
        s.set("epg.update_on_playlist_change", Value::Bool(false))
            .unwrap();
        assert!(matches!(
            decide(&s, Trigger::Startup, &old),
            Decision::Refresh(RefreshReason::Stale { .. })
        ));
        assert_eq!(
            decide(&s, Trigger::PlaylistChanged, &fresh),
            Decision::Refresh(RefreshReason::PlaylistChanged)
        );
        // Only on request.
        s.set("epg.update", Value::choice("on_request")).unwrap();
        assert_eq!(
            decide(&s, Trigger::Timer, &old),
            Decision::Keep { next_check: None }
        );
        assert_eq!(
            decide(&s, Trigger::Manual, &old),
            Decision::Refresh(RefreshReason::Requested)
        );
        // A changed playlist still refreshes the guide.
        assert_eq!(
            decide(&s, Trigger::PlaylistChanged, &fresh),
            Decision::Refresh(RefreshReason::PlaylistChanged)
        );
    }

    #[test]
    fn storage_options_no_longer_follow_settings() {
        let mut s = Settings::new();
        s.set("epg.keep_past", Value::Duration(3 * DAY * 1000))
            .unwrap();
        s.set("epg.store_descriptions", Value::Bool(false)).unwrap();
        let guides = with_storage(configs(&sources(false)));
        assert_eq!(
            guides[0].store,
            StoreOptions {
                store_descriptions: true,
                past_days_to_keep: Some(iptv_import::KEEP_PAST_MAX_DAYS)
            }
        );
        assert_eq!(stored_past_days(), iptv_import::KEEP_PAST_MAX_DAYS);
        // A guide fetched with the earlier storage settings (a week, no
        // descriptions) is downloaded again once.
        let mut earlier = configs(&sources(false));
        for config in &mut earlier {
            config.store = StoreOptions {
                store_descriptions: false,
                past_days_to_keep: Some(7),
            };
        }
        let fetched = stored(&earlier);
        let o = none();
        assert_eq!(
            plan_with(
                &s,
                Trigger::Startup,
                &guides,
                nothing(&o),
                Some(&fetched),
                NOW
            ),
            Decision::Refresh(RefreshReason::FeedsChanged)
        );
    }

    /// Finished programs are kept for the longest catch-up archive of the
    /// stored channels, at least the old default's week (#282).
    #[test]
    fn finished_programs_are_pruned_after_the_longest_archive() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(prune_before(&store, NOW).unwrap(), NOW - 7 * DAY);
    }

    #[test]
    fn the_status_says_how_the_last_update_went() {
        let guides = configs(&sources(false));
        assert_eq!(status_of(None), GuideStatus::Empty);
        let mut g = stored(&guides);
        assert_eq!(
            status_of(Some(&guide_snapshot(&g))),
            GuideStatus::Updated {
                at: NOW - 3600,
                channels: 10
            }
        );
        g.last_error = Some(ImportErrorKind::Network);
        g.attempted_at = Some(NOW - 60);
        assert_eq!(
            status_of(Some(&guide_snapshot(&g))),
            GuideStatus::Failed {
                at: NOW - 60,
                kind: ImportErrorKind::Network
            }
        );
    }

    #[test]
    fn a_failed_imports_kind_is_stored_without_its_details() {
        use iptv_import::{AuthProblem, FetchError, FetchErrorKind, ParseProblem, Step};
        use iptv_providers::{StalkerError, StalkerErrorKind};
        let cases = [
            (
                ImportError::InvalidConfig("no link".into()),
                ImportErrorKind::InvalidConfig,
            ),
            (ImportError::Canceled, ImportErrorKind::Canceled),
            (
                ImportError::Network {
                    step: Step::Playlist,
                    error: FetchError::new(FetchErrorKind::Connect, "refused"),
                },
                ImportErrorKind::Network,
            ),
            (
                ImportError::HttpStatus {
                    step: Step::Playlist,
                    status: 500,
                },
                ImportErrorKind::HttpStatus,
            ),
            (
                ImportError::Auth {
                    step: Step::AccountInfo,
                    problem: AuthProblem::HttpStatus(401),
                },
                ImportErrorKind::AccountRejected,
            ),
            (
                ImportError::Parse {
                    step: Step::Playlist,
                    problem: ParseProblem::NotAPlaylist,
                },
                ImportErrorKind::InvalidBody,
            ),
            (
                ImportError::Portal {
                    step: Step::Authentication,
                    error: StalkerError::with_text(StalkerErrorKind::Portal, None),
                },
                ImportErrorKind::Other,
            ),
            (
                ImportError::Empty {
                    step: Step::Playlist,
                },
                ImportErrorKind::Other,
            ),
            (ImportError::Storage("disk".into()), ImportErrorKind::Other),
        ];
        for (error, kind) in cases {
            assert_eq!(error_kind(&error), kind, "{error:?}");
        }
    }

    #[test]
    fn a_day_old_guide_is_downloaded_again() {
        let guides = configs(&sources(false));
        let mut stored = stored(&guides);
        stored.replaced_at = Some(NOW - DAY);
        let o = none();
        assert!(matches!(
            plan(Trigger::Startup, &guides, nothing(&o), Some(&stored), NOW),
            Decision::Refresh(RefreshReason::Stale { .. })
        ));
    }
}
