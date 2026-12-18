//! UI-independent source queries and guide evidence inspection.
//! All expensive reads run on a bounded analysis lane; probes use the owner's
//! bounded worker pool and existing transport policy. No browser state is read.

#![warn(missing_docs)]

mod probe;
pub use crate::model::{InspectionControl, ProbeLease, ProbeRequest, ProbeTarget, QUERY_DEADLINE};
use crate::time::Instant;
use crate::{Runtime, store_service::Services};
use iptv_import::CancelToken;
pub use iptv_library::inspection::*;
pub(crate) use probe::Vault;
use std::{
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
    time::Duration,
};

#[cfg(feature = "test-support")]
pub(crate) type ScanHook = Box<dyn FnMut() + Send>;
pub(crate) async fn guarded<T>(
    services: &Services,
    control: &InspectionControl,
    deadline: Instant,
    future: impl Future<Output = InspectionResult<T>>,
) -> InspectionResult<T> {
    if !services.is_current() {
        return Err(InspectionError::OwnerClosed);
    }
    if control.cancel.is_canceled() {
        return Err(InspectionError::Canceled);
    }
    let mut work = pin!(future);
    let mut stop = pin!(control.cancel.canceled());
    let mut closed = pin!(services.closed());
    let race = poll_fn(|cx| {
        if closed.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(InspectionError::OwnerClosed));
        }
        if stop.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(InspectionError::Canceled));
        }
        if let Poll::Ready(result) = work.as_mut().poll(cx) {
            return Poll::Ready(result);
        }
        Poll::Pending
    });
    let result = services
        .timeout_at(deadline, race)
        .await
        .unwrap_or(Err(InspectionError::Deadline));
    if !services.is_current() {
        return Err(InspectionError::OwnerClosed);
    }
    result
}

/// Set to `off` (app scenarios do, see `isolated.rs`) to stop the standard
/// guide-read deadline expiring on real time: a loaded machine otherwise
/// decides whether a scenario's read succeeds. Any other value keeps it.
#[cfg(feature = "test-support")]
pub const QUERY_DEADLINE_ENV: &str = "IPTV_TEST_QUERY_DEADLINE";

/// The time a read asking for `requested` gets.
pub(crate) fn query_budget(requested: Duration) -> Duration {
    #[cfg(feature = "test-support")]
    if std::env::var_os(QUERY_DEADLINE_ENV).is_some_and(|value| value == "off") {
        return unexpiring(requested);
    }
    requested
}

/// Lifts only the standard deadline: a shorter one was chosen by a test or a
/// caller that expects it to expire.
#[cfg(feature = "test-support")]
fn unexpiring(requested: Duration) -> Duration {
    if requested < QUERY_DEADLINE {
        requested
    } else {
        Duration::from_secs(60 * 60)
    }
}

#[cfg(all(test, feature = "test-support"))]
mod query_budget_tests {
    use super::*;

    #[test]
    fn only_the_standard_deadline_is_lifted() {
        let short = QUERY_DEADLINE - Duration::from_millis(1);
        assert_eq!(unexpiring(short), short);
        assert_eq!(unexpiring(QUERY_DEADLINE), Duration::from_secs(60 * 60));
    }
}

pub(crate) fn query_with_deadline<T: Send + 'static, F>(
    owner: &Runtime,
    control: InspectionControl,
    maximum: Duration,
    operation: F,
) -> impl Future<Output = InspectionResult<T>> + use<T, F>
where
    F: FnOnce(&iptv_store_sqlite::Store) -> iptv_store_sqlite::Result<InspectionResult<T>>
        + Send
        + 'static,
{
    let ready = owner.inspection.ready();
    let services = owner.services();
    let deadline = Instant::now() + query_budget(control.timeout.min(maximum));
    let token = CancelToken::new();
    let operation_cancel = token.clone();
    let slot = owner.inspection.admit();
    #[cfg(feature = "test-support")]
    let mut scan = owner.inspection.take_scan_hook();
    let read: std::pin::Pin<
        Box<dyn Future<Output = iptv_store_sqlite::Result<InspectionResult<T>>> + Send>,
    > = match slot {
        Some(slot) => Box::pin(services.analyze(move |store| {
            let _slot = slot;
            #[cfg(feature = "test-support")]
            {
                store.inspection_read_until(
                    token,
                    crate::time::expiry(deadline),
                    move || {
                        if let Some(mut hook) = scan.take() {
                            hook();
                        }
                    },
                    operation,
                )
            }
            #[cfg(not(feature = "test-support"))]
            {
                store.inspection_read_until(token, crate::time::expiry(deadline), || {}, operation)
            }
        })),
        None => Box::pin(async { Ok(Err(InspectionError::Busy)) }),
    };
    let accepted = services.clone();
    let guard = owner.inspection.register(operation_cancel.clone());
    let task = services.spawn(async move {
        let result = guarded(&accepted, &control, deadline, async move {
            if !ready {
                return Err(InspectionError::Storage);
            }
            read.await.map_err(|_| InspectionError::Storage)?
        })
        .await;
        if result.is_err() {
            operation_cancel.cancel();
        }
        result
    });
    async move {
        let _guard = guard;
        task.await.map_err(|_| InspectionError::OwnerClosed)?
    }
}

pub(crate) fn sports_observation_key(parts: impl IntoIterator<Item = impl AsRef<[u8]>>) -> String {
    iptv_store_sqlite::inspection_digest(parts)
}

pub(crate) fn recheck_sports_airing<F>(
    owner: &Runtime,
    control: InspectionControl,
    (dismissal, prior): (SportsDismissal, Option<SportsDismissal>),
    window: TimeWindow,
    now: i64,
    description_at: Option<i64>,
    verify: F,
) -> impl Future<Output = InspectionResult<i64>> + use<F>
where
    F: FnOnce(SportsEvidence, bool) -> InspectionResult<i64> + Send + 'static,
{
    query_with_deadline(owner, control, QUERY_DEADLINE, move |store| {
        // A sealed option supplies one source and channel. The analysis step
        // returns only its eligibility deadline and never returns guide records.
        let exact = store.inspection_with_access(
            iptv_store_sqlite::InspectionAccess {
                unrestricted: true,
                grants: Vec::new(),
            },
            |store| {
                let subject = &dismissal.channel;
                let evidence = match store.sports_evidence_with_descriptions(
                    &Query::source(subject.source),
                    window,
                    now,
                    Some(subject),
                    |listing| description_at == Some(listing.start),
                    |_, _, _, _, _| true,
                )? {
                    Ok(value) => value,
                    Err(error) => return Ok(Err(error)),
                };
                let mut dismissed = store.sports_dismissed(&dismissal)?;
                if !dismissed && let Some(prior) = prior {
                    dismissed = store.sports_dismissed(&prior)?;
                }
                Ok(verify(evidence, dismissed))
            },
        )?;
        Ok(exact)
    })
}

/// A standalone, read-only connection for an aggregate Sports report.
#[cfg(feature = "native")]
pub(crate) struct SportsReportCatalog(iptv_store_sqlite::Store);

#[cfg(feature = "native")]
impl SportsReportCatalog {
    pub(crate) fn open(
        path: &std::path::Path,
        key: &crate::model::DatabaseKey,
    ) -> InspectionResult<Self> {
        iptv_store_sqlite::Store::open_encrypted_reader(path, key)
            .map(Self)
            .map_err(|_| InspectionError::Storage)
    }

    pub(crate) fn read<T>(
        &self,
        unrestricted: bool,
        read: impl FnOnce(SportsReportRead<'_>) -> InspectionResult<T>,
    ) -> InspectionResult<T> {
        let access = iptv_store_sqlite::InspectionAccess {
            unrestricted,
            grants: Vec::new(),
        };
        self.0
            .inspection_with_access(access, |store| Ok(read(SportsReportRead(store))))
            .map_err(|_| InspectionError::Storage)?
    }
}

/// One shared read transaction with no session grants or writer access.
#[cfg(feature = "native")]
pub(crate) struct SportsReportRead<'a>(&'a iptv_store_sqlite::Store);

#[cfg(feature = "native")]
impl SportsReportRead<'_> {
    pub(crate) fn preferences(
        &self,
    ) -> InspectionResult<(
        iptv_core::sports::BrowsePreferences,
        Vec<iptv_core::sports::mappings::Binding>,
    )> {
        Ok((
            self.0
                .sports_browse_preferences()
                .map_err(|_| InspectionError::Storage)?,
            self.0
                .sports_mappings()
                .map_err(|_| InspectionError::Storage)?,
        ))
    }

    pub(crate) fn guide(
        &self,
        query: &Query,
        window: iptv_core::sports::Interval,
        now: i64,
        wants_description: impl Fn(&SportsDescriptionInput<'_>) -> bool,
        retain: impl Fn(&str, Option<&str>, &str, Option<&str>, i64) -> bool,
        priority: impl FnMut(
            &ChannelRef,
            &str,
            &[String],
            Option<&str>,
            Option<&str>,
            Option<&str>,
        ) -> u8,
    ) -> InspectionResult<SportsEvidence> {
        self.0
            .sports_evidence_by_priority(
                query,
                TimeWindow {
                    from: window.start(),
                    to: window.end(),
                },
                now,
                None,
                (wants_description, retain, |_, _| false),
                (priority, || true, || true),
            )
            .map_err(|_| InspectionError::Storage)?
            .map(|(evidence, _)| evidence)
    }

    pub(crate) fn dismissed(&self, dismissal: &SportsDismissal) -> InspectionResult<bool> {
        self.0
            .sports_dismissed(dismissal)
            .map_err(|_| InspectionError::Storage)
    }

    pub(crate) fn approvals(&self) -> InspectionResult<Vec<SportsFixtureApproval>> {
        self.0
            .sports_fixture_approvals()
            .map_err(|_| InspectionError::Storage)
    }

    pub(crate) fn sources(&self) -> InspectionResult<Vec<(iptv_library::SourceId, String)>> {
        let collect = || -> iptv_store_sqlite::Result<_> {
            let mut enabled = Vec::new();
            for source in self.0.sources()? {
                if self.0.source_policy(source.id)?.enabled {
                    enabled.push((source.id, self.0.source_incarnation(source.id)?));
                }
            }
            Ok(enabled)
        };
        collect().map_err(|_| InspectionError::Storage)
    }
}

fn query<T: Send + 'static, F>(
    owner: &Runtime,
    control: InspectionControl,
    operation: F,
) -> impl Future<Output = InspectionResult<T>> + use<T, F>
where
    F: FnOnce(&iptv_store_sqlite::Store) -> iptv_store_sqlite::Result<InspectionResult<T>>
        + Send
        + 'static,
{
    query_with_deadline(owner, control, QUERY_DEADLINE, operation)
}

pub(crate) fn inspection_access(
    snapshot: &crate::parental::Snapshot,
) -> iptv_store_sqlite::InspectionAccess {
    use iptv_core::parental::ContentKind;
    use std::sync::atomic::Ordering;

    let current = snapshot.epoch.load(Ordering::SeqCst) == snapshot.at;
    let now = crate::parental::now_ms();
    iptv_store_sqlite::InspectionAccess {
        unrestricted: !snapshot.access.policy.protects(ContentKind::Live)
            || (current && snapshot.access.all_content_granted(now)),
        grants: if current {
            snapshot
                .access
                .content_grants()
                .filter(|grant| snapshot.access.granted(grant, now))
                .cloned()
                .collect()
        } else {
            Vec::new()
        },
    }
}

fn inspection_context(snapshot: &crate::parental::Snapshot) -> String {
    use sha2::Digest;

    let access = inspection_access(snapshot);
    format!(
        "{:x}",
        sha2::Sha256::digest(format!("{}:{access:?}", snapshot.policy_at).as_bytes())
    )
}

pub(crate) fn authorized_query<T, F, K>(
    owner: &Runtime,
    control: InspectionControl,
    authorization: crate::parental::Snapshot,
    operation: F,
    channels: K,
) -> impl Future<Output = InspectionResult<T>> + use<T, F, K>
where
    T: Send + 'static,
    F: FnOnce(&iptv_store_sqlite::Store) -> iptv_store_sqlite::Result<InspectionResult<T>>
        + Send
        + 'static,
    K: FnOnce(&T) -> Vec<ChannelRef> + Send + 'static,
{
    let services = owner.services();
    let reading = authorization.clone();
    let read = query(owner, control, move |store| {
        store.inspection_with_access(inspection_access(&reading), |store| {
            let value = match operation(store)? {
                Ok(value) => value,
                Err(error) => return Ok(Err(error)),
            };
            let mut grants = Vec::new();
            for channel in channels(&value) {
                grants.extend(crate::store_service::ParentalRepo::inspection_dependencies(
                    store, &reading, &channel,
                )?);
            }
            Ok(Ok((value, grants)))
        })
    });
    async move {
        let (value, grants) = read.await?;
        if !services.is_current() {
            return Err(InspectionError::OwnerClosed);
        }
        if !authorization.inspection_current(&grants) {
            return Err(InspectionError::PermissionDenied);
        }
        Ok(value)
    }
}

impl Runtime {
    /// Looks up a single source-scoped channel under the current access policy.
    pub fn inspect_channel(
        &self,
        key: ChannelRef,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<ChannelInfo>> + use<> {
        let authorization = self.parental_snapshot();
        authorized_query(
            self,
            control,
            authorization,
            move |store| store.inspection_channel(&key),
            |channel| vec![channel.key.clone()],
        )
    }
    /// Queries a bounded page of channels in the explicitly requested source scope.
    pub fn query_channels(
        &self,
        mut request: Query,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Page<ChannelInfo>>> + use<> {
        let authorization = self.parental_snapshot();
        let owner = format!(
            "{}:{}",
            self.inspection.context(self.services().epoch()),
            inspection_context(&authorization)
        );
        authorized_query(
            self,
            control,
            authorization,
            move |store| {
                let cursor = request.cursor.take();
                request.cursor = match unseal(cursor, &owner) {
                    Ok(c) => c,
                    Err(e) => return Ok(Err(e)),
                };
                Ok(store
                    .inspection_channels(&request)?
                    .map(|page| seal(page, &owner)))
            },
            |page| {
                page.items
                    .iter()
                    .map(|channel| channel.key.clone())
                    .collect()
            },
        )
    }
    /// Queries a bounded page of programs in a half-open UTC interval.
    pub fn query_programs(
        &self,
        mut request: Query,
        window: TimeWindow,
        channel: Option<ChannelRef>,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Page<ProgramInfo>>> + use<> {
        let subject = channel.clone();
        let authorization = self.parental_snapshot();
        let owner = format!(
            "{}:{}",
            self.inspection.context(self.services().epoch()),
            inspection_context(&authorization)
        );
        authorized_query(
            self,
            control,
            authorization,
            move |store| {
                request.cursor = match unseal(request.cursor.take(), &owner) {
                    Ok(c) => c,
                    Err(e) => return Ok(Err(e)),
                };
                Ok(store
                    .inspection_programs(&request, window, channel.as_ref())?
                    .map(|p| seal(p, &owner)))
            },
            move |page| {
                subject
                    .into_iter()
                    .chain(page.items.iter().map(|program| program.channel.clone()))
                    .collect()
            },
        )
    }
    /// Lists configured-feed alternatives and matching evidence for a channel.
    pub fn epg_candidates(
        &self,
        key: ChannelRef,
        mut request: Query,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Page<Candidate>>> + use<> {
        let subject = key.clone();
        let authorization = self.parental_snapshot();
        let owner = format!(
            "{}:{}",
            self.inspection.context(self.services().epoch()),
            inspection_context(&authorization)
        );
        authorized_query(
            self,
            control,
            authorization,
            move |store| {
                request.cursor = match unseal(request.cursor.take(), &owner) {
                    Ok(c) => c,
                    Err(e) => return Ok(Err(e)),
                };
                Ok(store
                    .inspection_candidates(&key, &request)?
                    .map(|p| seal(p, &owner)))
            },
            move |_| vec![subject],
        )
    }
    /// Reports guide coverage in a UTC interval for the requested channels.
    pub fn epg_audit(
        &self,
        mut request: Query,
        window: TimeWindow,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Page<Coverage>>> + use<> {
        let authorization = self.parental_snapshot();
        let owner = format!(
            "{}:{}",
            self.inspection.context(self.services().epoch()),
            inspection_context(&authorization)
        );
        authorized_query(
            self,
            control,
            authorization,
            move |store| {
                request.cursor = match unseal(request.cursor.take(), &owner) {
                    Ok(c) => c,
                    Err(e) => return Ok(Err(e)),
                };
                Ok(store
                    .inspection_coverage(&request, window)?
                    .map(|p| seal(p, &owner)))
            },
            |page| {
                page.items
                    .iter()
                    .map(|coverage| coverage.channel.key.clone())
                    .collect()
            },
        )
    }
}
fn seal<T>(mut page: Page<T>, owner: &str) -> Page<T> {
    if let Some(cursor) = &mut page.next {
        cursor.context = format!("{owner}:{}", cursor.context);
    }
    page
}
fn unseal(cursor: Option<Cursor>, owner: &str) -> InspectionResult<Option<Cursor>> {
    cursor
        .map(|mut c| {
            c.context = c
                .context
                .strip_prefix(&format!("{owner}:"))
                .ok_or(InspectionError::StaleCursor)?
                .to_owned();
            Ok(c)
        })
        .transpose()
}
