//! Native import and refresh orchestration. No UI toolkit dependency.
use super::private_files::Client as NetClient;
use super::store_service::Services;
use super::{guides, opening, stored, wizard_map};
use crate::time::now_unix;
use iptv_core::add_playlist::{
    FailureKind, ImportCounts, ImportFailure, ImportInput, ImportProgress, ImportStage,
};
use iptv_epg::GuideStore;
use iptv_guide::playback::PlaybackContext;
use iptv_import::{
    CancelToken, Catalog, Decision, EpgImport, EpgSourceConfig, ImportError, ImportOptions,
    NoProgress, Progress, ProgressSink, Trigger, import_epg, import_source_into,
};
use iptv_providers::{
    SecretUrl,
    model::{Channel, ContentKind, Group, Source},
};
use iptv_store_sqlite::{
    CatalogCounts, CatalogStage, EpgStage, GuideSource, ImportErrorKind, SourceId, Store,
    StoreError, StoredGuide,
};
use tokio::sync::mpsc::UnboundedSender as Sender;
#[cfg(all(test, feature = "test-support"))]
mod recovery_tests;

/// Authority captured before I/O, checked again on the writer before mutation.
/// A reused numeric source ID or an edit cannot inherit an old import's result.
#[derive(Clone)]
pub(crate) struct Publication {
    cancel: CancelToken,
    source: Option<StoredPublication>,
    authorization: crate::parental::Snapshot,
}

#[derive(Clone)]
struct StoredPublication {
    id: SourceId,
    incarnation: String,
    config: iptv_providers::model::SourceConfig,
    expected_name: String,
}

#[derive(Debug)]
pub(crate) enum PublicationError {
    Superseded,
    Denied,
    Store(StoreError),
}
impl From<StoreError> for PublicationError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
impl std::fmt::Display for PublicationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Superseded => f.write_str("import superseded"),
            Self::Denied => f.write_str("import blocked by parental controls"),
            Self::Store(error) => error.fmt(f),
        }
    }
}
impl PublicationError {
    fn failure(&self) -> ImportFailure {
        ImportFailure::new(match self {
            Self::Superseded | Self::Store(StoreError::SourceNotFound(_)) => FailureKind::Canceled,
            Self::Denied => FailureKind::Auth,
            Self::Store(_) => FailureKind::Storage,
        })
    }
}

impl Publication {
    pub(crate) fn capture(
        services: &Services,
        job: &Job,
        cancel: &CancelToken,
        authorization: &crate::parental::Snapshot,
        expected: Option<String>,
    ) -> Result<Self, PublicationError> {
        if cancel.is_canceled() {
            return Err(PublicationError::Superseded);
        }
        let job = job.clone();
        let auth = authorization.clone();
        let source = services.blocking(move |store| {
            if !crate::store_service::ParentalRepo::import_allowed(
                store,
                job.stored,
                &job.source.config,
                job.edit,
                &auth,
            )? {
                return Ok(Err(PublicationError::Denied));
            }
            let source = match job.stored {
                Some(id) => {
                    let stored = store.source(id)?.ok_or(StoreError::SourceNotFound(id))?;
                    // A refresh can wait in the bounded pool while source details
                    // change. It must not adopt the newer incarnation and then
                    // fetch using the older job's connection configuration.
                    if expected
                        .as_ref()
                        .is_some_and(|incarnation| *incarnation != stored.incarnation)
                        || (!job.edit && stored.source.config != job.source.config)
                    {
                        return Ok(Err(PublicationError::Superseded));
                    }
                    Some(StoredPublication {
                        id,
                        incarnation: stored.incarnation,
                        config: stored.source.config,
                        // The playlist editor captured the name before queueing.
                        // Direct imports can also request an explicit rename.
                        expected_name: if expected.is_some() {
                            job.source.name
                        } else {
                            stored.source.name
                        },
                    })
                }
                None => None,
            };
            Ok(Ok(source))
        })??;
        Ok(Self {
            cancel: cancel.clone(),
            source,
            authorization: authorization.clone(),
        })
    }

    fn stage_publication(
        &self,
        job: &Job,
        guide_urls: Vec<SecretUrl>,
        planned: Vec<GuideSource>,
    ) -> iptv_store_sqlite::StagePublication {
        let mut publication = iptv_store_sqlite::StagePublication::new()
            .provider_guides(guide_urls, job.stored.is_none().then_some(planned));
        if let Some(source) = &self.source {
            publication = publication.expect_source(&source.incarnation, &source.expected_name);
        }
        if job.edit {
            publication = publication.details(job.source.clone());
        }
        publication
    }

    fn current(&self, store: &Store) -> Result<bool, StoreError> {
        if self.cancel.is_canceled() {
            return Ok(false);
        }
        if let Some(expected) = &self.source {
            let Some(current) = store.source(expected.id)? else {
                return Ok(false);
            };
            if current.incarnation != expected.incarnation
                || current.source.config != expected.config
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
/// An import to run.
#[derive(Clone)]
pub struct Job {
    pub source: Source,
    pub epg_url: Option<ImportGuide>,
    /// `None`: add the source to the store once it imported. `Some`:
    /// refresh that stored source.
    pub stored: Option<SourceId>,
    pub purpose: Purpose,
    /// `source` holds new details (link, login, User-Agent) for the stored
    /// source: they replace the stored ones once they imported; a failure
    /// leaves the stored source and its data as they were.
    pub edit: bool,
}

/// A guide attached to a new playlist import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportGuide {
    /// A user-entered guide that must load before publishing the playlist.
    Required(SecretUrl),
    /// An inferred guide that can load after publishing the playlist.
    Suggested(SecretUrl),
}

impl Job {
    pub(crate) fn has_required_guide(&self) -> bool {
        matches!(self.epg_url, Some(ImportGuide::Required(_)))
    }
}

/// Why a source is imported, which decides what reaches the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// A new source from the wizard: shown once it imported.
    Add,
    /// The stored source opening at startup: its stored channels and guide
    /// at once, then refreshed; its last channel may start.
    Startup,
    /// The user chose another stored source: as at startup, but nothing
    /// starts playing.
    Switch,
    /// "Refresh now" of the source on screen: the refreshed data replaces
    /// what is shown.
    Refresh,
    /// "Refresh now" of another stored source: kept in the store only; the
    /// screen and its guide timers stay as they are.
    Background,
    /// A constituent of the aggregated guide: cached data first, independent refresh.
    Combined,
}

impl Purpose {
    pub fn shows(self) -> bool {
        !matches!(self, Self::Background | Self::Combined)
    }

    /// What the store has is shown before the network.
    pub fn shows_stored_first(self) -> bool {
        matches!(self, Self::Startup | Self::Switch | Self::Combined)
    }

    /// The guide's refresh trigger: opening uses the stored guide while it
    /// is fresh; an added or refreshed playlist downloads it again.
    pub fn trigger(self) -> Trigger {
        match self {
            Self::Startup | Self::Switch | Self::Combined => Trigger::Startup,
            Self::Add | Self::Refresh | Self::Background => Trigger::PlaylistChanged,
        }
    }
}

/// What an import reports, on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Progress(ImportProgress),
    /// The catalog is saved and on screen; its guide may still be loading.
    Done(Result<ImportCounts, ImportFailure>),
}

/// The lists the guide is built from.
pub struct Imported {
    pub groups: Vec<Group>,
    pub channels: Vec<Channel>,
    /// What the source's streams need (headers, account, session).
    pub playback: Streams,
    pub guide: GuideStore,
    pub now: i64,
    /// The stored source, whose descriptions are read on demand.
    pub source: SourceId,
    /// Whether the last channel may start (its stream can be resolved).
    pub resume: bool,
    /// True only when this result came from publishing a fresh playlist import
    /// (not a cached or stored-first shortcut), used by the `import_publication`
    /// boundary-delay seam.
    #[cfg(feature = "test-support")]
    pub(crate) fresh_playlist: bool,
}

impl Imported {
    pub(crate) fn current(rebuilt: crate::store_service::RebuiltSchedule) -> Self {
        Self {
            groups: rebuilt.groups,
            channels: rebuilt.channels,
            playback: Streams::Current,
            guide: rebuilt.guide,
            now: rebuilt.now,
            source: rebuilt.source,
            resume: rebuilt.resume,
            #[cfg(feature = "test-support")]
            fresh_playlist: false,
        }
    }
}

/// Where a new schedule gets its playback context.
pub enum Streams {
    /// Its own, with the streams the account allows at once (when it says).
    New(
        Option<PlaybackContext>,
        Option<u32>,
        std::sync::Arc<iptv_guide::playback::SourceAuthority>,
    ),
    /// The schedule on screen's (a refreshed guide of the same source).
    Current,
}

pub enum Msg {
    Progress(ImportProgress),
    /// When to look at `source`'s guide again (unix time).
    NextCheck {
        source: SourceId,
        at: i64,
    },
    /// The refresh policy asks for no further check of `source`'s guide:
    /// only a request or a restart looks at it again. Work that cannot
    /// tell (it failed, or could not read the store) sends neither.
    NoCheck {
        source: SourceId,
    },
    /// A guide worker could not run. The refresh policy did not answer.
    WorkerUnavailable,
    Playlist(Result<(ImportCounts, Box<Imported>), ImportFailure>),
    /// What the store has (before the playlist), or the source's guide
    /// loaded after the playlist was reported.
    Guide(Box<Imported>),
    /// What the store has, with only the first screen's programs
    /// (`opening.rs`); a `Guide` follows. The window read waits until the
    /// [`opening::Shown`] is dropped.
    FirstScreen(Box<Imported>, opening::Held, opening::Shown),
}

#[derive(Clone, Copy)]
pub enum GuideRead {
    Check,
    RestoreAndCheck,
    CacheOnly,
}

/// The import on the calling worker, to its end (tests drive it so).
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn run(
    services: &Services,
    job: Job,
    tx: &Sender<Msg>,
    cancel: &CancelToken,
    revoked: &CancelToken,
    authorization: crate::parental::Snapshot,
) {
    services.block_on(pipeline(
        services,
        job,
        tx,
        cancel,
        revoked,
        &authorization,
        None,
    ));
}

/// The timer's guide check: the stored feeds for the stored channels.
pub(crate) async fn guide_pipeline(
    services: &Services,
    source: SourceId,
    tx: &Sender<Msg>,
    read: GuideRead,
    cancel: &CancelToken,
) {
    if cancel.is_canceled() {
        return;
    }
    let now = now_unix();
    let stored::GuideInputs {
        state,
        guides,
        groups,
        channels,
        overrides,
    } = match stored::guide_inputs(services, source) {
        Ok(inputs) => inputs,
        Err(e) => {
            stored::unreadable(services, tx, source, now, &e);
            return;
        }
    };
    let matching = stored::Matching {
        channels: &channels,
        overrides: &overrides,
    };
    if !matches!(read, GuideRead::Check) {
        let guide = match stored::try_load_guide(services, source, now) {
            Ok(guide) => guide,
            Err(e) => {
                stored::unreadable(services, tx, source, now, &e);
                return;
            }
        };
        let _ = tx.send(Msg::Guide(Box::new(Imported {
            groups: groups.clone(),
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
    if matches!(read, GuideRead::CacheOnly) {
        return;
    }
    match stored::plan_with(
        &services.settings(),
        Trigger::Timer,
        &guides,
        matching,
        state.as_ref(),
        now,
    ) {
        Decision::Refresh(reason) => {
            log::info!("iptv data: downloading the guide ({reason:?})");
            match NetClient::new(services) {
                Ok(net) => {
                    let result = download_guide(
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
                            if cancel.is_canceled() {
                                return;
                            }
                            let guide = keep_guide(
                                services,
                                source,
                                import,
                                &guides,
                                matching,
                                now,
                                &[cancel],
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
                        Err(e) => {
                            if cancel.is_canceled() {
                                return;
                            }
                            log::warn!("iptv data: guide: {e}");
                            stored::record_failure(services, source, &e, &guides, &[cancel]);
                        }
                    }
                }
                Err(e) => log::warn!("iptv data: network client setup failed: {e}"),
            }
        }
        Decision::Discard => {
            stored::discard(services, source, &[cancel]);
            // Its programs went: the guide on screen shows none.
            let _ = tx.send(Msg::Guide(Box::new(Imported {
                groups,
                channels: channels.clone(),
                playback: Streams::Current,
                guide: GuideStore::default(),
                now,
                source,
                resume: false,
                #[cfg(feature = "test-support")]
                fresh_playlist: false,
            })));
        }
        Decision::Keep { .. } | Decision::Backoff { .. } => {}
    }
    send_next_check(services, tx, source, &guides, matching);
}

/// Tells the UI when to look at the guide again, or that the policy asks
/// for no check; when the store cannot say, see [`stored::unreadable`].
pub(crate) fn send_next_check(
    services: &Services,
    tx: &Sender<Msg>,
    source: SourceId,
    guides: &[EpgSourceConfig],
    matching: stored::Matching<'_>,
) {
    let now = now_unix();
    let _ = match stored::next_check(services, source, guides, matching, now) {
        Ok(Some(at)) => tx.send(Msg::NextCheck { source, at }),
        Ok(None) => tx.send(Msg::NoCheck { source }),
        Err(e) => return stored::unreadable(services, tx, source, now, &e),
    };
}

/// Reports to the UI as the wizard's progress.
struct Forward<'a>(&'a Sender<Msg>);

impl ProgressSink for Forward<'_> {
    fn report(&mut self, progress: &Progress) {
        let _ = self
            .0
            .send(Msg::Progress(wizard_map::progress_of(progress)));
    }
}

pub(crate) async fn pipeline(
    services: &Services,
    job: Job,
    tx: &Sender<Msg>,
    cancel: &CancelToken,
    revoked: &CancelToken,
    authorization: &crate::parental::Snapshot,
    expected: Option<String>,
) {
    let publication = match Publication::capture(services, &job, cancel, authorization, expected) {
        Ok(publication) => publication,
        Err(error) => {
            if !services.is_current() {
                return send_failure(tx, ImportFailure::new(FailureKind::Canceled));
            }
            log::warn!("iptv data: import could not start: {error}");
            return send_failure(tx, error.failure());
        }
    };
    let pipeline = CatalogPipeline {
        services,
        job: &job,
        tx,
        cancel,
        revoked,
        publication: &publication,
        now: now_unix(),
    };
    pipeline.run().await;
}

fn cached_catalog(services: &Services, job: &Job) -> Option<(SourceId, Vec<Group>, Vec<Channel>)> {
    let id = job
        .stored
        .filter(|id| !job.edit && !network_due(services, *id, job.purpose))?;
    let (groups, channels) = stored::catalog(services, id).ok()?;
    (!channels.is_empty()).then_some((id, groups, channels))
}

fn send_failure(tx: &Sender<Msg>, failure: ImportFailure) {
    let _ = tx.send(Msg::Playlist(Err(failure)));
}

struct GuidePlan {
    sources: Vec<GuideSource>,
    overrides: iptv_epg::Overrides,
    typed: Option<Downloaded>,
}

struct SavedImport {
    id: SourceId,
    counts: ImportCounts,
    sources: Vec<EpgSourceConfig>,
    overrides: iptv_epg::Overrides,
    authority: std::sync::Arc<iptv_guide::playback::SourceAuthority>,
    typed: Option<Downloaded>,
}

/// The inputs and fences shared by the phases of one accepted catalog import.
struct CatalogPipeline<'a> {
    services: &'a Services,
    job: &'a Job,
    tx: &'a Sender<Msg>,
    cancel: &'a CancelToken,
    revoked: &'a CancelToken,
    publication: &'a Publication,
    now: i64,
}

impl CatalogPipeline<'_> {
    fn stops(&self) -> [&CancelToken; 2] {
        [self.cancel, self.revoked]
    }

    async fn run(&self) {
        if let Some((id, groups, channels)) = cached_catalog(self.services, self.job) {
            self.report_cached_catalog(id, groups, channels);
            self.refresh_cached_guide(id).await;
            return;
        }
        self.run_fresh_catalog().await;
    }

    fn report_cached_catalog(&self, id: SourceId, groups: Vec<Group>, channels: Vec<Channel>) {
        let Self {
            services,
            job,
            tx,
            publication,
            now,
            ..
        } = *self;
        let counts = ImportCounts {
            channels: channels.len() as u32,
            groups: groups.len() as u32,
            movies: 0,
            series: 0,
        };
        let guide = stored::load_guide(services, id, now).unwrap_or_default();
        let context = super::playback::stored_context(&job.source.config);
        let source = publication.source.as_ref().expect("stored publication");
        let authority = std::sync::Arc::new(iptv_guide::playback::SourceAuthority::new(
            source.id.0,
            source.incarnation.clone(),
            source.config.clone(),
        ));
        let _ = tx.send(Msg::Playlist(Ok((
            counts,
            Box::new(Imported {
                groups,
                channels,
                guide,
                now,
                source: id,
                resume: context.is_some(),
                playback: Streams::New(context, None, authority),
                #[cfg(feature = "test-support")]
                fresh_playlist: false,
            }),
        ))));
    }

    async fn refresh_cached_guide(&self, id: SourceId) {
        let Self {
            services,
            job,
            tx,
            cancel,
            revoked,
            now,
            ..
        } = *self;
        let stops = self.stops();
        let stored::GuideInputs {
            state,
            guides,
            groups,
            channels,
            overrides,
        } = match stored::guide_inputs(services, id) {
            Ok(inputs) => inputs,
            Err(e) => return stored::unreadable(services, tx, id, now, &e),
        };
        let matching = stored::Matching {
            channels: &channels,
            overrides: &overrides,
        };
        match stored::plan_with(
            &services.settings(),
            job.purpose.trigger(),
            &guides,
            matching,
            state.as_ref(),
            now,
        ) {
            Decision::Refresh(_) if revoked.is_canceled() => {}
            Decision::Refresh(_) => match NetClient::new(services) {
                Ok(net) => {
                    match download_guide(
                        &net,
                        Some(id),
                        &guides,
                        matching,
                        now,
                        &mut NoProgress,
                        cancel,
                        None,
                    )
                    .await
                    {
                        Ok(import) => {
                            let guide =
                                keep_guide(services, id, import, &guides, matching, now, &stops)
                                    .await;
                            let _ = tx.send(Msg::Guide(Box::new(Imported {
                                groups,
                                channels: channels.clone(),
                                guide,
                                now,
                                source: id,
                                resume: false,
                                playback: Streams::Current,
                                #[cfg(feature = "test-support")]
                                fresh_playlist: false,
                            })));
                        }
                        Err(ImportError::Canceled) => {}
                        Err(_) if stops.iter().any(|stop| stop.is_canceled()) => {}
                        Err(e) => stored::record_failure(services, id, &e, &guides, &stops),
                    }
                }
                Err(e) => {
                    log::warn!("iptv data: network client setup failed: {e}");
                    stored::record_client_failure(services, id, &guides, &stops);
                }
            },
            Decision::Discard => {
                stored::discard(services, id, &stops);
                let _ = tx.send(Msg::Guide(Box::new(Imported {
                    groups,
                    channels: channels.clone(),
                    guide: GuideStore::default(),
                    now,
                    source: id,
                    resume: false,
                    playback: Streams::Current,
                    #[cfg(feature = "test-support")]
                    fresh_playlist: false,
                })));
            }
            _ => {}
        }
        send_next_check(services, tx, id, &guides, matching);
    }

    async fn run_fresh_catalog(&self) {
        let Self {
            services, job, tx, ..
        } = *self;
        let stored_guide = job.stored.and_then(|id| stored::guide_state(services, id));
        let (net, stage, catalog) = match self.import_staged_catalog(stored_guide.is_some()).await {
            Ok(imported) => imported,
            Err(failure) => return send_failure(tx, failure),
        };
        let plan = match self.prepare_guide_plan(&net, &catalog).await {
            Ok(plan) => plan,
            Err(failure) => return send_failure(tx, failure),
        };
        let saved = match self.save_catalog(&catalog, stage, plan).await {
            Ok(saved) => saved,
            Err(failure) => return send_failure(tx, failure),
        };
        self.finish_catalog(&net, &catalog, saved, stored_guide.as_ref())
            .await;
    }

    async fn import_staged_catalog(
        &self,
        has_stored_guide: bool,
    ) -> Result<(NetClient, CatalogStage, Catalog), ImportFailure> {
        let Self {
            services, job, now, ..
        } = *self;
        let net = NetClient::new(services).map_err(|error| {
            log::warn!("iptv data: network client setup failed: {error}");
            ImportFailure::new(FailureKind::Network)
        })?;
        let options = import_options(services, job, now);
        let stage = create_catalog_stage(services)?;
        let (catalog, stage) = self
            .download_catalog(has_stored_guide, &net, &options, stage)
            .await?;
        Ok((net, stage, catalog))
    }

    async fn download_catalog(
        &self,
        has_stored_guide: bool,
        net: &NetClient,
        options: &ImportOptions,
        mut stage: CatalogStage,
    ) -> Result<(Catalog, CatalogStage), ImportFailure> {
        let Self {
            services,
            job,
            tx,
            cancel,
            publication,
            ..
        } = *self;
        if let Err((kind, failure)) = self.refresh_picked_file().await {
            if !job.edit {
                record_failure(services, job.stored, kind, publication);
            }
            self.schedule_stored_guide(has_stored_guide);
            return Err(failure);
        }
        let mut config = job.source.config.clone();
        if let iptv_providers::model::SourceConfig::Emby(emby) = &mut config
            && emby.device_id.is_empty()
        {
            let mut id = [0; 16];
            (services.ports().entropy)(&mut id)
                .map_err(|_| ImportFailure::new(FailureKind::Storage))?;
            emby.device_id = id.iter().map(|byte| format!("{byte:02x}")).collect();
        }
        let mut progress = Forward(tx);
        let mut catalog = match import_source_into(
            net,
            &config,
            options,
            &mut progress,
            cancel,
            &mut stage,
        )
        .await
        {
            Ok(catalog) => catalog,
            Err(error) => {
                log::warn!("iptv data: {:?} import failed: {error}", job.source.kind());
                if !matches!(error, ImportError::Canceled) && !job.edit {
                    record_failure(
                        services,
                        job.stored,
                        stored::error_kind(&error),
                        publication,
                    );
                }
                self.schedule_stored_guide(has_stored_guide);
                return Err(wizard_map::failure_of(&error));
            }
        };
        if catalog.is_empty() && !matches!(catalog.source, iptv_import::SourceMeta::Emby { .. }) {
            if !job.edit {
                record_failure(services, job.stored, ImportErrorKind::Other, publication);
            }
            return Err(ImportFailure::new(FailureKind::EmptyPlaylist));
        }
        match stage
            .load_channels()
            .and_then(|channels| stage.load_groups().map(|groups| (channels, groups)))
        {
            Ok((channels, groups)) => {
                catalog.channels = channels;
                catalog.groups = groups;
            }
            Err(error) => {
                log::warn!("iptv data: staged catalog read failed: {error}");
                return Err(ImportFailure::new(FailureKind::Storage));
            }
        }
        Ok((catalog, stage))
    }

    /// A failed catalog import leaves the stored guide in charge: ask
    /// when it next needs checking.
    fn schedule_stored_guide(&self, has_stored_guide: bool) {
        let Self {
            services,
            job,
            tx,
            now,
            ..
        } = *self;
        if let Some(id) = job.stored.filter(|_| has_stored_guide) {
            match stored::guide_inputs(services, id) {
                Ok(inputs) => send_next_check(services, tx, id, &inputs.guides, inputs.matching()),
                Err(error) => stored::unreadable(services, tx, id, now, &error),
            }
        }
    }

    /// A refresh of a picked playlist file reads the user's file again
    /// (#551): its origin is copied over the private copy the import
    /// reads. Adding or relinking a file just made that copy.
    async fn refresh_picked_file(&self) -> Result<(), (ImportErrorKind, ImportFailure)> {
        let Self { services, job, .. } = *self;
        let iptv_providers::model::SourceConfig::M3u(config) = &job.source.config else {
            return Ok(());
        };
        let Some(origin) = &config.origin else {
            return Ok(());
        };
        if job.edit || job.purpose == Purpose::Add {
            return Ok(());
        }
        crate::picked_files::refresh_copy(services, config.location.expose(), origin.expose())
            .await
            .map_err(|error| {
                log::warn!("iptv data: the playlist file could not be copied again: {error}");
                match error {
                    crate::file_host::documents::DocumentError::Unavailable => (
                        ImportErrorKind::FileUnavailable,
                        ImportFailure::new(FailureKind::FileUnavailable),
                    ),
                    crate::file_host::documents::DocumentError::Other(_) => (
                        ImportErrorKind::Other,
                        ImportFailure::new(FailureKind::Storage),
                    ),
                }
            })
    }

    async fn prepare_guide_plan(
        &self,
        net: &NetClient,
        catalog: &Catalog,
    ) -> Result<GuidePlan, ImportFailure> {
        let Self {
            services,
            job,
            tx,
            cancel,
            now,
            ..
        } = *self;
        let guide_urls = catalog.guide_urls();
        let sources = match job.stored {
            Some(id) => {
                services.blocking_read(move |store| store.plan_provider_guides(id, &guide_urls))
            }
            None => plan_new_guides(job.epg_url.as_ref(), &guide_urls)
                .map_err(|error| StoreError::InvalidData(error.to_string())),
        }
        .map_err(|error| {
            log::warn!("iptv data: guide identity planning failed: {error}");
            ImportFailure::new(FailureKind::Storage)
        })?;
        let overrides = job
            .stored
            .map(|id| stored::overrides(services, id))
            .transpose()
            .map_err(|error| {
                log::warn!("iptv data: guide choices: {error}");
                ImportFailure::new(FailureKind::Storage)
            })?
            .unwrap_or_default();
        let matching = stored::Matching {
            channels: &catalog.channels,
            overrides: &overrides,
        };
        let typed = if job.has_required_guide() {
            let mut progress = Forward(tx);
            match download_guide(
                net,
                job.stored,
                &stored::configs_for(&sources, &job.source.config),
                matching,
                now,
                &mut progress,
                cancel,
                Some(guides::FIRST_USER_FEED),
            )
            .await
            {
                Ok(import) => Some(import),
                Err(error) => {
                    log::warn!("iptv data: the typed guide failed: {error}");
                    let mut failure = wizard_map::failure_of(&error);
                    if failure.kind != FailureKind::Canceled {
                        failure.input = Some(ImportInput::GuideAddress);
                    }
                    return Err(failure);
                }
            }
        } else {
            None
        };
        Ok(GuidePlan {
            sources,
            overrides,
            typed,
        })
    }

    async fn save_catalog(
        &self,
        catalog: &Catalog,
        mut stage: CatalogStage,
        mut plan: GuidePlan,
    ) -> Result<SavedImport, ImportFailure> {
        let Self {
            services,
            job,
            tx,
            cancel,
            revoked,
            publication,
            now,
        } = *self;
        if cancel.is_canceled() {
            return Err(ImportFailure::new(FailureKind::Canceled));
        }
        let _ = tx.send(Msg::Progress(ImportProgress {
            stage: ImportStage::Saving,
            done: 0,
            total: None,
        }));
        #[cfg(feature = "test-support")]
        services.before_publication();
        let matching = stored::Matching {
            channels: &catalog.channels,
            overrides: &plan.overrides,
        };
        let required_guide = if job.stored.is_none() && services.ports().store_host.is_some() {
            plan.typed.take().map(|download| RequiredGuide {
                download,
                fingerprint: matching.fingerprint(),
                now,
                revoked: revoked.clone(),
            })
        } else {
            None
        };
        let mut job = job.clone();
        if let iptv_import::SourceMeta::Emby {
            credentials,
            server_name,
        } = &catalog.source
        {
            stage.set_provider_progress_time(now);
            if job.stored.is_none() || job.edit {
                job.source.config = iptv_providers::model::SourceConfig::Emby(credentials.clone());
            }
            if job.stored.is_none()
                && let Some(name) = server_name
            {
                job.source.name = name.clone();
            }
        }
        let saved = save_published(
            services,
            &job,
            catalog,
            &plan.sources,
            stage,
            publication,
            required_guide,
        )
        .await
        .map_err(|error| {
            log::warn!("iptv data: store: {error}");
            if cancel.is_canceled() || !services.is_current() {
                ImportFailure::new(FailureKind::Canceled)
            } else {
                error.failure()
            }
        })?;
        let (id, counts, sources, authority) = saved;
        Ok(SavedImport {
            id,
            counts: ImportCounts {
                channels: counts.channels,
                groups: counts.groups,
                movies: counts.vod,
                series: counts.series,
            },
            sources: stored::configs_for(&sources, &job.source.config),
            overrides: plan.overrides,
            authority: std::sync::Arc::new(authority),
            typed: plan.typed,
        })
    }

    async fn finish_catalog(
        &self,
        net: &NetClient,
        catalog: &Catalog,
        mut saved: SavedImport,
        stored_guide: Option<&StoredGuide>,
    ) {
        let Self {
            services,
            job,
            tx,
            now,
            ..
        } = *self;
        let matching = stored::Matching {
            channels: &catalog.channels,
            overrides: &saved.overrides,
        };
        if job.has_required_guide() {
            let guide = match saved.typed.take() {
                Some(import) => {
                    keep_guide(
                        services,
                        saved.id,
                        import,
                        &saved.sources,
                        matching,
                        now,
                        &self.stops(),
                    )
                    .await
                }
                None => stored::load_guide(services, saved.id, now).unwrap_or_default(),
            };
            self.report_playlist(catalog, &saved, guide);
            return send_next_check(services, tx, saved.id, &saved.sources, matching);
        }
        self.finish_automatic_guide(net, catalog, &saved, matching, stored_guide)
            .await;
    }

    async fn finish_automatic_guide(
        &self,
        net: &NetClient,
        catalog: &Catalog,
        saved: &SavedImport,
        matching: stored::Matching<'_>,
        stored_guide: Option<&StoredGuide>,
    ) {
        let Self {
            services,
            job,
            tx,
            cancel,
            revoked,
            now,
            ..
        } = *self;
        let guides = &saved.sources;
        let stops = self.stops();
        match stored::plan_with(
            &services.settings(),
            job.purpose.trigger(),
            guides,
            matching,
            stored_guide,
            now,
        ) {
            Decision::Refresh(reason) => {
                log::info!("iptv data: downloading the guide ({reason:?})");
                self.report_playlist(
                    catalog,
                    saved,
                    stored::load_guide(services, saved.id, now).unwrap_or_default(),
                );
                let downloaded = if revoked.is_canceled() {
                    Err(ImportError::Canceled)
                } else {
                    download_guide(
                        net,
                        Some(saved.id),
                        guides,
                        matching,
                        now,
                        &mut NoProgress,
                        cancel,
                        None,
                    )
                    .await
                };
                match downloaded {
                    Ok(import) => {
                        let guide =
                            keep_guide(services, saved.id, import, guides, matching, now, &stops)
                                .await;
                        let _ = tx.send(Msg::Guide(self.imported(catalog, saved, guide)));
                    }
                    Err(ImportError::Canceled) => {}
                    Err(_) if stops.iter().any(|stop| stop.is_canceled()) => {}
                    Err(error) => {
                        log::warn!("iptv data: guide: {error}");
                        stored::record_failure(services, saved.id, &error, guides, &stops);
                    }
                }
            }
            Decision::Discard => {
                stored::discard(services, saved.id, &stops);
                self.report_playlist(catalog, saved, GuideStore::default());
            }
            decision => {
                log::info!("iptv data: using the stored guide ({decision:?})");
                self.report_playlist(
                    catalog,
                    saved,
                    stored::load_guide(services, saved.id, now).unwrap_or_default(),
                );
            }
        }
        send_next_check(services, tx, saved.id, guides, matching);
    }

    fn report_playlist(&self, catalog: &Catalog, saved: &SavedImport, guide: GuideStore) {
        #[cfg(feature = "test-support")]
        self.services.before_report();
        #[cfg_attr(not(feature = "test-support"), allow(unused_mut))]
        let mut imported = self.imported(catalog, saved, guide);
        #[cfg(feature = "test-support")]
        {
            imported.fresh_playlist = true;
        }
        let _ = self.tx.send(Msg::Playlist(Ok((saved.counts, imported))));
    }

    fn imported(&self, catalog: &Catalog, saved: &SavedImport, guide: GuideStore) -> Box<Imported> {
        Box::new(Imported {
            groups: catalog.groups.clone(),
            channels: catalog.channels.clone(),
            playback: Streams::New(
                super::playback::context_for(&self.job.source.config, &catalog.source),
                super::playback::account_streams(&catalog.source),
                saved.authority.clone(),
            ),
            guide,
            now: self.now,
            source: saved.id,
            resume: true,
            #[cfg(feature = "test-support")]
            fresh_playlist: false,
        })
    }
}

fn import_options(services: &Services, job: &Job, now: i64) -> ImportOptions {
    let target = job.stored.map_or(iptv_settings::Target::Global, |id| {
        iptv_settings::Target::playlist(id.0.to_string())
    });
    let include_vod = services
        .settings()
        .bool(iptv_settings::keys::PLAYLISTS_INCLUDE_VOD, &target);
    let mut options = ImportOptions::new(now).with_vod(include_vod, include_vod);
    // Bound the whole live/VOD catalog download, including slow Xtream boxes.
    options.limits.elapsed = CATALOG_IMPORT_TIME;
    #[cfg(debug_assertions)]
    {
        options.allow_private_fixture =
            cfg!(feature = "test-support") || crate::build_config::DEV_PLAYLIST.is_some();
    }
    options
}

fn create_catalog_stage(services: &Services) -> Result<CatalogStage, ImportFailure> {
    let _ = std::fs::create_dir_all(services.directory());
    CatalogStage::create_in_with(services.directory(), |path| {
        let path = path.to_owned();
        services.blocking(move |store| store.open_staging_connection(&path))
    })
    .inspect_err(|error| log::warn!("iptv data: catalog staging failed: {error}"))
    .map_err(|_| ImportFailure::new(FailureKind::Storage))
}

/// The guide sources an import starts from: the stored source's, or the
/// guide typed for a new source.
fn plan_new_guides(
    guide: Option<&ImportGuide>,
    provider_urls: &[SecretUrl],
) -> Result<Vec<GuideSource>, guides::GuideFeedError> {
    let required = match guide {
        Some(ImportGuide::Required(url)) => {
            vec![guides::user_source(
                guides::FIRST_USER_FEED,
                url.clone(),
                None,
            )]
        }
        _ => Vec::new(),
    };
    let mut sources = guides::sync_provider(&required, provider_urls)?;
    if let Some(ImportGuide::Suggested(url)) = guide
        && !provider_urls.contains(url)
    {
        let feed = guides::next_user_feed(&sources)?;
        sources.push(guides::user_source(feed, url.clone(), None));
    }
    Ok(sources)
}

#[cfg(test)]
#[test]
fn a_matching_header_guide_reuses_the_provider_feed() {
    let url = SecretUrl::new("https://panel.example.test/xmltv.php?username=demo&password=sample");
    let suggestion = ImportGuide::Suggested(url.clone());
    let sources = plan_new_guides(Some(&suggestion), std::slice::from_ref(&url)).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].provider_index, Some(0));
    assert_eq!(sources[0].url, url);
}

/// A downloaded guide not stored yet: how it matched, and its programs
/// staged in a file next to the store (deleted when this is dropped, so a
/// guide that is never kept leaves the stored one as it was).
pub(crate) struct Downloaded {
    pub import: EpgImport,
    pub stage: EpgStage,
}

/// Stores a downloaded guide and reads it back without descriptions (the
/// stored one, if any, when the store fails or one of `stops` superseded
/// the download: `stored::replace`).
pub(crate) async fn keep_guide(
    services: &Services,
    id: SourceId,
    guide: Downloaded,
    guides: &[EpgSourceConfig],
    matching: stored::Matching<'_>,
    now: i64,
    stops: &[&CancelToken],
) -> GuideStore {
    if let Err(e) =
        stored::replace_published(services, id, guide, guides, matching, now, stops).await
    {
        log::warn!("iptv data: could not store the guide: {e}");
    }
    stored::load_guide(services, id, now).unwrap_or_default()
}

/// Downloads `guides` for the catalog's channels with the user's guide
/// choices, streaming the programs to a stage file (memory stays small
/// whatever the guide's size). The guide `must_load` (the one the user
/// just typed), when given, must load.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_guide<P: ProgressSink>(
    net: &NetClient,
    source: Option<SourceId>,
    guides: &[EpgSourceConfig],
    matching: stored::Matching<'_>,
    now: i64,
    progress: &mut P,
    cancel: &CancelToken,
    must_load: Option<iptv_epg::FeedId>,
) -> Result<Downloaded, ImportError> {
    // The stage file belongs to the owner the client reads for.
    let services = net.services();
    let directory = services.directory().to_owned();
    let mut stage = services
        .call(move |store| EpgStage::create_in_store(store, directory))
        .await
        .map_err(|e| ImportError::Storage(e.to_string()))?;
    let cached = services.guide_cache().wrap(net, source);
    let result = import_epg(
        &cached,
        guides,
        matching.channels,
        matching.overrides,
        now,
        &mut stage,
        progress,
        cancel,
    )
    .await;
    cached.invalidate_failed(guides, &result);
    let epg = result?;
    if let Some(Err(e)) = must_load
        .and_then(|id| epg.sources.iter().find(|o| o.id == id))
        .map(|o| &o.result)
    {
        return Err(e.clone());
    }
    Ok(Downloaded { import: epg, stage })
}

/// Stores the catalog: under a new source (removed again if the catalog
/// cannot be written) or the refreshed one (with its new details when they
/// were edited), and the guide sources with the provider's guides of now
/// (`planned` for a new source; a stored one's are read again, as the user
/// may have changed them meanwhile). Returns the guide sources saved.
type SavedCatalog = (
    SourceId,
    CatalogCounts,
    Vec<GuideSource>,
    iptv_guide::playback::SourceAuthority,
);
pub(crate) fn save(
    services: &Services,
    job: &Job,
    catalog: &Catalog,
    planned: &[GuideSource],
    stage: CatalogStage,
    publication: &Publication,
) -> Result<SavedCatalog, PublicationError> {
    let job = job.clone();
    let guide_urls = catalog.guide_urls();
    let planned = planned.to_vec();
    let publication = publication.clone();
    // Lists of movies or series that failed while the rest imported: kept
    // with the import so an empty Movies screen offers Retry, not Refresh.
    let failed = |kind| {
        catalog
            .on_demand_failures
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, e)| stored::error_kind(e))
    };
    let on_demand = (failed(ContentKind::Movie), failed(ContentKind::Series));
    let saved = services.blocking(move |store| {
        if !publication.current(store)? {
            return Ok(Err(PublicationError::Superseded));
        }
        if !crate::store_service::ParentalRepo::import_allowed(
            store,
            job.stored,
            &job.source.config,
            job.edit,
            &publication.authorization,
        )? {
            return Ok(Err(PublicationError::Denied));
        }
        let mut stage = stage;
        stage.set_on_demand_errors(on_demand.0, on_demand.1);
        let changes = publication.stage_publication(&job, guide_urls, planned);
        let (id, counts, sources) = save_in(store, &job, changes, stage)?;
        let stored = store.source(id)?.ok_or(StoreError::SourceNotFound(id))?;
        if stored.source.config != job.source.config {
            return Ok(Err(PublicationError::Superseded));
        }
        Ok(Ok((
            id,
            counts,
            sources,
            super::playback::source_authority(&stored),
        )))
    })??;
    Ok(saved)
}

/// The new browser source's required guide, staged before publication.
struct RequiredGuide {
    download: Downloaded,
    fingerprint: u64,
    now: i64,
    revoked: CancelToken,
}

enum GuidePhase {
    Staged(Box<RequiredGuide>),
    Writing(Box<stored::GuidePublish>),
    Ready(Store),
}

/// [`save`], where the host keeps the store: the catalog and any required
/// guide run in slices on one publish copy. Natively it is [`save`] itself.
async fn save_published(
    services: &Services,
    job: &Job,
    catalog: &Catalog,
    planned: &[GuideSource],
    stage: CatalogStage,
    publication: &Publication,
    required_guide: Option<RequiredGuide>,
) -> Result<SavedCatalog, PublicationError> {
    if services.ports().store_host.is_none() {
        return save(services, job, catalog, planned, stage, publication);
    }
    let failed = |kind| {
        catalog
            .on_demand_failures
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, e)| stored::error_kind(e))
    };
    let outcome = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let guide_revoked = required_guide.as_ref().map(|guide| guide.revoked.clone());
    let published = services
        .publish(CatalogPublish {
            job: job.clone(),
            guide_urls: catalog.guide_urls(),
            planned: planned.to_vec(),
            stage: Some(stage),
            on_demand: (failed(ContentKind::Movie), failed(ContentKind::Series)),
            publication: publication.clone(),
            outcome: outcome.clone(),
            source: None,
            provisional_source: None,
            running: crate::publish::Replacing::Idle,
            guide: required_guide.map(|guide| GuidePhase::Staged(Box::new(guide))),
            guide_revoked: guide_revoked.clone(),
        })
        .await;
    match (
        published,
        outcome.load(std::sync::atomic::Ordering::Relaxed),
    ) {
        (Ok(saved), _) => saved,
        (Err(_), SUPERSEDED) => Err(PublicationError::Superseded),
        // Canceled between its slices ([`CatalogPublish::canceled`]).
        (Err(_), _)
            if publication.cancel.is_canceled()
                || guide_revoked.is_some_and(|token| token.is_canceled()) =>
        {
            Err(PublicationError::Superseded)
        }
        (Err(_), DENIED) => Err(PublicationError::Denied),
        (Err(error), _) => Err(PublicationError::Store(error)),
    }
}

/// [`CatalogPublish::outcome`]: superseded before it was written.
const SUPERSEDED: u8 = 1;
/// [`CatalogPublish::outcome`]: parental controls refused it.
const DENIED: u8 = 2;

/// A catalog publish as a sliced job ([`save_published`]).
struct CatalogPublish {
    job: Job,
    guide_urls: Vec<SecretUrl>,
    planned: Vec<GuideSource>,
    stage: Option<CatalogStage>,
    on_demand: (Option<ImportErrorKind>, Option<ImportErrorKind>),
    publication: Publication,
    /// Why `prepare` refused it, when it did ([`SUPERSEDED`], [`DENIED`]).
    outcome: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// The source written, including one that exists only on the copy.
    source: Option<SourceId>,
    /// An ordinary add's live row, removed if its replacement fails.
    provisional_source: Option<SourceId>,
    running: crate::publish::Replacing<iptv_store_sqlite::CatalogReplacement<'static, Store>>,
    guide: Option<GuidePhase>,
    guide_revoked: Option<CancelToken>,
}

impl crate::publish::Publish for CatalogPublish {
    type Output = Result<SavedCatalog, PublicationError>;

    fn prepare(&mut self, live: &mut Store) -> Result<(), StoreError> {
        if !self.publication.current(live)? {
            self.outcome
                .store(SUPERSEDED, std::sync::atomic::Ordering::Relaxed);
            return Err(StoreError::Unavailable("import superseded"));
        }
        if !crate::store_service::ParentalRepo::import_allowed(
            live,
            self.job.stored,
            &self.job.source.config,
            self.job.edit,
            &self.publication.authorization,
        )? {
            self.outcome
                .store(DENIED, std::sync::atomic::Ordering::Relaxed);
            return Err(StoreError::Unavailable(
                "import blocked by parental controls",
            ));
        }
        self.source = self.job.stored;
        if self.source.is_none() && self.guide.is_none() {
            let id = live.add_source(&self.job.source)?;
            self.source = Some(id);
            self.provisional_source = Some(id);
        }
        Ok(())
    }

    fn start(&mut self, mut copy: Store) -> Result<(), StoreError> {
        let id = if let Some(id) = self.source {
            id
        } else {
            // A new source with a required guide first becomes visible
            // to live readers when both replacements have swapped in.
            let id = copy.add_source(&self.job.source)?;
            self.source = Some(id);
            id
        };
        let mut stage = self
            .stage
            .take()
            .ok_or(StoreError::Unavailable("the catalog publish started twice"))?;
        stage.set_on_demand_errors(self.on_demand.0, self.on_demand.1);
        let publication = self.publication.stage_publication(
            &self.job,
            std::mem::take(&mut self.guide_urls),
            std::mem::take(&mut self.planned),
        );
        self.running = crate::publish::Replacing::Stepping(
            iptv_store_sqlite::CatalogReplacement::from_stage(copy, id, stage, publication)?,
        );
        Ok(())
    }

    fn step(&mut self, rows: u32) -> Result<bool, StoreError> {
        if let Some(GuidePhase::Writing(guide)) = self.guide.as_mut() {
            if !guide.step(rows)? {
                return Ok(false);
            }
            let Some(GuidePhase::Writing(mut guide)) = self.guide.take() else {
                unreachable!("the guide completed its last slice");
            };
            let mut copy = guide.take_copy().ok_or(crate::publish::MISSING_COPY)?;
            // Feed results and pruning also belong to the provisional add.
            guide.finish(&mut copy)?;
            self.guide = Some(GuidePhase::Ready(copy));
            return Ok(true);
        }
        if matches!(self.guide, Some(GuidePhase::Ready(_))) {
            return Ok(true);
        }
        if !self.running.step(rows)? {
            return Ok(false);
        }
        let Some(GuidePhase::Staged(required)) = self.guide.take() else {
            return Ok(true);
        };
        let required = *required;
        let id = self.source.ok_or(StoreError::Unavailable(
            "the catalog publish was not prepared",
        ))?;
        let sources = self
            .running
            .report()
            .and_then(|report| report.guides.as_deref())
            .unwrap_or_default();
        let configs = stored::configs_for(sources, &self.job.source.config);
        let copy = self
            .running
            .take_copy()
            .ok_or(crate::publish::MISSING_COPY)?;
        let mut guide = Box::new(stored::GuidePublish::new(
            id,
            required.download,
            &configs,
            required.fingerprint,
            required.now,
            stored::Stops::of(&[&required.revoked]),
        ));
        guide.start(copy)?;
        self.guide = Some(GuidePhase::Writing(guide));
        Ok(false)
    }

    fn take_copy(&mut self) -> Option<Store> {
        match self.guide.take() {
            Some(GuidePhase::Ready(copy)) => Some(copy),
            Some(GuidePhase::Writing(mut guide)) => guide.take_copy(),
            Some(GuidePhase::Staged(_)) | None => self.running.take_copy(),
        }
    }

    fn finish(self: Box<Self>, live: &mut Store) -> Result<Self::Output, StoreError> {
        let id = self.source.ok_or(StoreError::Unavailable(
            "the catalog publish was not prepared",
        ))?;
        let published = self.running.done().ok_or(StoreError::Unavailable(
            "the catalog publish did not finish",
        ))?;
        log::info!(
            "iptv data: saved {} channels for source {}",
            published.counts.channels,
            id.0
        );
        let stored = live.source(id)?.ok_or(StoreError::SourceNotFound(id))?;
        if stored.source.config != self.job.source.config {
            return Ok(Err(PublicationError::Superseded));
        }
        Ok(Ok((
            id,
            published.counts,
            published.guides.unwrap_or_default(),
            super::playback::source_authority(&stored),
        )))
    }

    fn failed(&mut self, live: &mut Store) {
        if let Some(id) = self.provisional_source {
            let _ = live.delete_source(id);
        }
    }

    /// The user's Cancel during Saving: `prepare` looked at it once, and
    /// the slices that follow run in later turns.
    fn canceled(&self) -> bool {
        self.publication.cancel.is_canceled()
            || self
                .guide_revoked
                .as_ref()
                .is_some_and(CancelToken::is_canceled)
    }
}

fn save_in(
    store: &mut Store,
    job: &Job,
    publication: iptv_store_sqlite::StagePublication,
    stage: CatalogStage,
) -> Result<(SourceId, CatalogCounts, Vec<GuideSource>), StoreError> {
    let (id, added) = match job.stored {
        Some(id) => (id, false),
        None => (store.add_source(&job.source)?, true),
    };
    let written =
        iptv_store_sqlite::CatalogReplacement::from_stage(&mut *store, id, stage, publication)
            .and_then(iptv_store_sqlite::CatalogReplacement::finish);
    if written.is_err() && added {
        let _ = store.delete_source(id);
    }
    let published = written?;
    let counts = published.counts;
    let sources = published.guides.unwrap_or_default();
    log::info!(
        "iptv data: saved {} channels for source {}",
        counts.channels,
        id.0
    );
    Ok((id, counts, sources))
}

/// Notes a failed refresh on the stored source (kind only).
pub(crate) fn record_failure(
    services: &Services,
    stored: Option<SourceId>,
    kind: ImportErrorKind,
    publication: &Publication,
) {
    let Some(id) = stored else {
        return;
    };
    let publication = publication.clone();
    if let Err(e) = services.blocking(move |store| {
        if !publication.current(store)? {
            return Ok(());
        }
        store.record_import_failure(id, kind)
    }) {
        log::warn!("iptv data: could not record the failure: {e}");
    }
}

/// Keeps a picked playlist file in the app's files (a picked document is
/// only readable now; a refresh reads the copy). Returns its path.
/// Total time of one catalog import ([`ImportOptions`] limits).
const CATALOG_IMPORT_TIME: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// A kept playlist file's name: letters, digits, `-`, `_` and `.` only, no
/// leading or trailing dot, and never a name Windows reserves (`con.m3u`),
/// which a whole-app backup would refuse to carry.
pub fn kept_file_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_matches('.');
    if name.is_empty() {
        "playlist.m3u".to_owned()
    } else if iptv_import::backup_manifest::portable_component(name) {
        name.to_owned()
    } else {
        format!("playlist-{name}")
    }
}

pub(crate) async fn keep_picked_file(
    services: &Services,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<String> {
    let path = crate::picked_files::new_document_path(services, name)
        .map_err(|_| std::io::Error::other("cannot create document identity"))?;
    let bytes = bytes.to_vec();
    // Windows CI has shown a picked file that never finished. These lines say
    // whether the store worker started the write and how long it took. They
    // carry sizes and times only, no file name or path.
    let size = bytes.len();
    let queued = crate::time::Instant::now();
    log::info!("iptv picked file: queued {size} bytes for the store worker");
    services
        .call(move |store| {
            let waited = queued.elapsed();
            let started = crate::time::Instant::now();
            super::private_files::create_document_dir(path.parent().unwrap_or(&path))?;
            super::private_files::write_atomic(store, &path, &mut bytes.as_slice())?;
            log::info!(
                "iptv picked file: kept {size} bytes after {} ms in the queue, written in {} ms",
                waited.as_millis(),
                started.elapsed().as_millis()
            );
            Ok(path.to_string_lossy().into_owned())
        })
        .await
        .map_err(|_| std::io::Error::other("private document cannot be saved"))
}

/// Cached startup/switch can avoid a playlist download independently of EPG policy.
pub(crate) fn network_due(services: &Services, id: SourceId, purpose: Purpose) -> bool {
    if !matches!(
        purpose,
        Purpose::Startup | Purpose::Switch | Purpose::Combined
    ) {
        return true;
    }
    services
        .blocking(move |store| Ok((store.source_policy(id)?, store.import_status(id)?)))
        .map(|(p, status)| {
            status.last_success_at.is_none()
                || p.due(
                    now_unix(),
                    status.last_attempt_at,
                    matches!(purpose, Purpose::Startup | Purpose::Combined),
                )
        })
        .unwrap_or(true)
}

#[cfg(all(test, feature = "native", feature = "test-support"))]
pub use shutdown_tests::drain_held_ui_import;

#[cfg(all(test, feature = "native"))]
mod shutdown_tests {
    use crate::{Ports, Runtime, SourceId};
    use iptv_import::CancelToken;

    #[test]
    fn drain_services_cancels_active_catalog_stage_import_and_waits_for_worker_exit() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6a; 32]))
        }));
        owner.start_services();

        let cancel = CancelToken::new();
        owner
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, cancel.clone()));

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let stage_dropped = Arc::new(AtomicBool::new(false));
        let worker_finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let stage_dropped_worker = Arc::clone(&stage_dropped);
        let worker_finished_worker = Arc::clone(&worker_finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = cancel.clone();

        let worker = services.clone();
        assert!(services.submit(true, move || {
            struct StageGuard {
                _stage: iptv_store_sqlite::CatalogStage,
                dropped: Arc<AtomicBool>,
            }
            impl Drop for StageGuard {
                fn drop(&mut self) {
                    self.dropped.store(true, Ordering::SeqCst);
                }
            }
            let stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            let _guard = StageGuard {
                _stage: stage,
                dropped: stage_dropped_worker,
            };
            entered_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !cancel_worker.is_canceled() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            observed_cancel_worker.store(cancel_worker.is_canceled(), Ordering::SeqCst);
            drop(_guard);
            worker_finished_worker.store(true, Ordering::SeqCst);
        }));

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("import worker did not open CatalogStage");

        let drained = owner.drain_services();
        let canceled = cancel.is_canceled();
        let worker_saw_cancel = observed_cancel.load(Ordering::SeqCst);
        let dropped = stage_dropped.load(Ordering::SeqCst);
        let finished = worker_finished.load(Ordering::SeqCst);
        // Always cancel so the worker exits cleanly even on a failing assertion.
        cancel.cancel();

        assert!(drained, "cooperative import worker should drain cleanly");
        assert!(canceled, "drain_services must cancel active source imports");
        assert!(
            worker_saw_cancel,
            "import worker must exit due to cancellation, not loop timeout"
        );
        assert!(
            dropped && finished,
            "drain_services must not return while a CatalogStage import worker is still running"
        );
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_reports_false_when_a_catalog_stage_worker_exceeds_deadline() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6b; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_ran_worker = Arc::clone(&queued_ran);

        let worker = services.clone();
        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv();
            drop(_stage);
            let _ = done_tx.send(());
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("held worker did not open CatalogStage");

        // Use a small non-zero limit so idle store lanes drain cleanly while
        // the held CatalogStage worker exceeds the deadline.
        owner
            .store
            .hooks
            .set_drain_limit(Some(std::time::Duration::from_millis(80)));
        let drained = owner.drain_services();
        // Verify specifically that the pool itself still reports undrained while
        // the CatalogStage worker is held (independent of store-lane timeout).
        assert!(
            !owner.store.drain_pool(crate::time::Instant::now()),
            "drain_pool must report false while a CatalogStage worker is still held"
        );
        // Queued work submitted after shutdown must be refused.
        assert!(!owner.services().submit(true, move || {
            queued_ran_worker.store(true, Ordering::SeqCst);
        }));

        // Always release and wait for the held worker to exit before process teardown.
        let _ = release_tx.send(());
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("held worker did not exit after release");

        assert!(
            !drained,
            "drain_services must return false when a CatalogStage worker is still held past deadline"
        );
        assert!(!queued_ran.load(Ordering::SeqCst));
    }

    #[test]
    fn lazy_first_submit_cannot_initialize_pool_after_close_or_drain() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6c; 32]))
        }));
        owner.start_services();
        // Capture accepted Services before any pool has been lazily created.
        let accepted = owner.services();
        assert!(accepted.is_current());

        // Closing the pool before store retirement must prevent lazy creation
        // even while `accepted.is_current()` is still true.
        owner.store.close_pool();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_worker = Arc::clone(&ran);
        assert!(
            !accepted.submit(true, move || {
                ran_worker.store(true, Ordering::SeqCst);
            }),
            "close_pool must block a lazy first submit before store retirement"
        );
        assert!(owner.drain_services());
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_does_not_deadlock_when_import_worker_waits_on_store_writer() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6d; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (proceed_tx, proceed_rx) = mpsc::channel();
        let (submitted_tx, submitted_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let _ = proceed_rx.recv();
            // call queues on the writer before returning the reply future.
            // Keep waiting on this worker while shutdown closes admission.
            let reply = worker.call(|store| store.sources());
            submitted_tx.send(()).unwrap();
            let sources = worker.block_on(reply);
            let _ = result_tx.send(sources.map(|rows| rows.len()));
            drop(_stage);
            finished_worker.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not open CatalogStage");

        let writer_hold = services.hold_writer();
        assert!(writer_hold.wait_entered(std::time::Duration::from_secs(5)));
        proceed_tx.send(()).unwrap();

        submitted_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not submit its request behind writer_hold");

        let admission_closed = owner.store.hooks.observe_admission_close();
        let releaser = std::thread::spawn(move || {
            // Proves drain_services entered store drain (closing admission)
            // before pool drain; if pool drain ran first, admission_closed
            // would never fire and this test would time out.
            assert!(admission_closed.wait_entered(std::time::Duration::from_secs(5)));
            writer_hold.release();
            admission_closed.release();
        });

        assert!(owner.drain_services());
        releaser.join().unwrap();
        assert_eq!(
            result_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("worker did not report writer result")
                .expect("writer request queued before shutdown must succeed"),
            0
        );
        assert!(finished.load(Ordering::SeqCst));
    }

    #[test]
    fn drop_cancels_active_imports_and_guide_checks_and_drains_pool() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6e; 32]))
        }));
        owner.start_services();

        let import_cancel = CancelToken::new();
        owner
            .imports
            .imports
            .borrow_mut()
            .insert(SourceId(1), (1, import_cancel.clone()));
        let generation = owner.imports.generation.with(std::cell::Cell::get);
        let (_, guide_cancel) = owner
            .schedule_guide_work(
                SourceId(2),
                generation,
                crate::guide_checks::GuideWork::Check,
            )
            .expect("guide work should schedule");

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let worker_finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker_finished_flag = Arc::clone(&worker_finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = guide_cancel.clone();

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !cancel_worker.is_canceled() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            observed_cancel_worker.store(cancel_worker.is_canceled(), Ordering::SeqCst);
            drop(_stage);
            worker_finished_flag.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not open CatalogStage");

        drop(owner);

        assert!(import_cancel.is_canceled());
        assert!(guide_cancel.is_canceled());
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "guide worker must exit due to cancellation, not loop timeout"
        );
        assert!(
            worker_finished.load(Ordering::SeqCst),
            "Runtime::drop must cancel guide checks and drain active pool workers"
        );
    }

    #[test]
    fn cancel_active_imports_cancels_wizard_completions_and_updating() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x6f; 32]))
        }));
        owner.start_services();

        let wizard_cancel = CancelToken::new();
        *owner.imports.wizard_import.borrow_mut() =
            Some((iptv_core::add_playlist::ImportId(1), wizard_cancel.clone()));

        let completion_cancel = CancelToken::new();
        let completion = crate::library::import_completion(completion_cancel.clone());
        crate::library::track_import(&owner, SourceId(10), &completion);

        let updating_cancel = CancelToken::new();
        let updating = crate::library::import_completion(updating_cancel.clone());
        owner
            .imports
            .updating
            .borrow_mut()
            .push((SourceId(20), updating.clone()));

        assert!(owner.drain_services());

        assert!(wizard_cancel.is_canceled());
        assert!(owner.imports.wizard_import.borrow().is_none());
        assert!(completion.cancel.is_canceled());
        assert!(completion.guide.is_canceled());
        assert!(updating.cancel.is_canceled());
        assert!(updating.guide.is_canceled());
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn timed_out_pool_stays_tracked_across_restart_until_worker_exits() {
        use std::sync::mpsc;

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x70; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        assert!(services.submit(true, move || {
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv();
            let _ = done_tx.send(());
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("old worker did not start");

        owner
            .store
            .hooks
            .set_drain_limit(Some(std::time::Duration::ZERO));
        assert!(!owner.drain_services());

        // Restart services while the old worker is still active.
        owner.start_services();
        let restarted = owner.services();
        let (new_tx, new_rx) = mpsc::channel();
        assert!(restarted.submit(true, move || {
            let _ = new_tx.send(());
        }));
        new_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("restarted pool should accept new work");

        // Pool drain itself must still report false across restart while the
        // old pool's worker has not finished (independent of store-lane timeout).
        assert!(!owner.store.drain_pool(crate::time::Instant::now()));
        assert!(!owner.drain_services());

        let _ = release_tx.send(());
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("old worker did not exit after release");

        owner.store.hooks.set_drain_limit(None);
        owner.start_services();
        assert!(owner.drain_services());
    }

    #[test]
    fn worker_cancel_guard_cancels_post_playlist_guide_after_ui_completion_drops() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x71; 32]))
        }));
        owner.start_services();

        let cancel = CancelToken::new();
        let completion = crate::library::import_completion(cancel.clone());
        let guide = completion.guide.clone();
        crate::library::track_import(&owner, SourceId(30), &completion);

        let services = owner.services();
        let (entered_tx, entered_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);
        let observed_cancel_worker = Arc::clone(&observed_cancel);
        let cancel_worker = cancel.clone();
        let guide_worker = guide.clone();

        assert!(services.submit_import(
            true,
            None,
            [cancel.clone(), guide.clone()],
            move |_| async move {
                entered_tx.send(()).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !cancel_worker.is_canceled()
                    && !guide_worker.is_canceled()
                    && std::time::Instant::now() < deadline
                {
                    std::thread::yield_now();
                }
                observed_cancel_worker.store(
                    cancel_worker.is_canceled() || guide_worker.is_canceled(),
                    Ordering::SeqCst,
                );
                finished_worker.store(true, Ordering::SeqCst);
            },
            || {},
        ));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("guide worker did not start");

        // Simulate UI task disposal before drain_services(): the Weak entry in
        // imports.completions can no longer upgrade.
        drop(completion);

        let drained = owner.drain_services();
        let cancel_seen = cancel.is_canceled();
        let guide_seen = guide.is_canceled();
        cancel.cancel();
        guide.cancel();

        assert!(drained);
        assert!(cancel_seen && guide_seen);
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "guide worker must exit due to cancellation, not loop timeout"
        );
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(owner.store.tracked_import_cancels(), 0);
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn drain_services_releases_held_reports_before_draining_pool() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x72; 32]))
        }));
        owner.start_services();

        let host = owner.host_handle();
        host.hold_reports(true);

        let services = owner.services();
        let worker = services.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);

        assert!(services.submit(true, move || {
            let _stage =
                iptv_store_sqlite::CatalogStage::create_in_with(worker.directory(), |path| {
                    let path = path.to_owned();
                    worker.blocking(move |store| store.open_staging_connection(&path))
                })
                .unwrap();
            entered_tx.send(()).unwrap();
            worker.before_report();
            drop(_stage);
            finished_worker.store(true, Ordering::SeqCst);
        }));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker did not reach before_report");

        let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while host.reports_waiting() == 0 {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "worker did not park inside before_report"
            );
            std::thread::yield_now();
        }

        assert!(
            owner.drain_services(),
            "drain_services must release held test reports before draining the refresh pool"
        );
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(host.reports_waiting(), 0);
    }

    #[test]
    fn close_pool_drops_queued_cancel_guards_without_deadlock_or_leak() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x73; 32]))
        }));
        owner.start_services();

        let services = owner.services();
        let (started_tx, started_rx) = mpsc::channel();
        // Occupy both standard pool workers so the next submission stays queued.
        let mut releasers = Vec::new();
        for _ in 0..2 {
            let started_tx = started_tx.clone();
            let (tx, rx) = mpsc::channel();
            releasers.push(tx);
            assert!(services.submit(true, move || {
                started_tx.send(()).unwrap();
                let _ = rx.recv();
            }));
        }
        for _ in 0..2 {
            started_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("occupying worker did not start");
        }

        let queued_cancel = CancelToken::new();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_ran_worker = Arc::clone(&queued_ran);
        assert!(services.submit_import(
            false,
            None,
            [queued_cancel.clone()],
            move |_| async move {
                queued_ran_worker.store(true, Ordering::SeqCst);
            },
            || {},
        ));
        assert_eq!(owner.store.tracked_import_cancels(), 1);

        // Closing the pool drops the queued closure (and its ImportCancelGuard)
        // outside Pool's state lock, canceling its token and removing it from
        // Service's tracked list without AB-BA deadlock.
        owner.store.close_pool();
        assert!(queued_cancel.is_canceled());
        assert_eq!(owner.store.tracked_import_cancels(), 0);
        assert!(!queued_ran.load(Ordering::SeqCst));

        for tx in releasers {
            let _ = tx.send(());
        }
        assert!(owner.drain_services());
    }

    pub fn drain_held_ui_import(owner: &Runtime) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/x-mpegurl\r\n\r\n#EXTM3U\n#EXTINF:-1,Synthetic Channel\nhttp://127.0.0.1:1/stream\n",
            );
            let _ = stream.flush();
            let _ = connected_tx.send(());
            // Keep the HTTP body open until the test finishes so the real
            // pipeline worker stays mid-import until shutdown cancels it.
            let _ = stop_rx.recv();
        });

        let job = super::Job {
            source: iptv_providers::model::Source {
                name: "Synthetic".into(),
                config: iptv_providers::model::SourceConfig::M3u(
                    iptv_providers::model::M3uSourceConfig {
                        location: iptv_providers::SecretUrl::new(format!(
                            "http://{addr}/synthetic.m3u"
                        )),
                        user_agent: None,
                        referrer: None,
                        origin: None,
                    },
                ),
            },
            epg_url: None,
            stored: None,
            purpose: super::Purpose::Add,
            edit: false,
        };

        let cancel = CancelToken::new();
        let revoked = CancelToken::new();
        let cancel_worker = cancel.clone();
        let revoked_worker = revoked.clone();
        let authorization = owner.parental_snapshot();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = Arc::clone(&finished);

        // Do not register `cancel` in `owner.imports` — proves that
        // `Services::submit_import`'s internal cancel tracking alone cancels
        // and drains the real `imports::pipeline` worker on shutdown.
        assert!(owner.services().submit_import(
            true,
            None,
            [cancel.clone(), revoked.clone()],
            move |worker| async move {
                super::pipeline(
                    &worker,
                    job,
                    &tx,
                    &cancel_worker,
                    &revoked_worker,
                    &authorization,
                    None,
                )
                .await;
                finished_worker.store(true, Ordering::SeqCst);
            },
            || panic!("native test host should have import workers"),
        ));

        connected_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("real imports::pipeline worker did not connect to mock server");

        let drained = owner.drain_services();
        let _ = stop_tx.send(());
        server.join().unwrap();

        assert!(
            drained,
            "drain_services must cancel and drain real submit_import pipeline worker"
        );
        assert!(cancel.is_canceled() && revoked.is_canceled());
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(owner.store.tracked_import_cancels(), 0);
        assert!(!owner.store.has_open_connections());
    }

    #[test]
    fn drain_services_cancels_and_drains_real_submit_import_pipeline() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x74; 32]))
        }));
        owner.start_services();
        drain_held_ui_import(&owner);
    }
}
