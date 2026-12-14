//! Stored playlist mutations, the library snapshot, and import preparation.
//!
//! One refresh per playlist runs at a time; each has a ticket, so a
//! canceled one never overwrites what a newer one reports.
use std::rc::Rc;

use crate::guides;
use crate::imports::{Job, Purpose, Update};
use crate::model::{SourceId, StoreError, StoredSource};
use iptv_core::add_playlist::FailureKind;
use iptv_import::CancelToken;

pub use crate::model::Activity;

pub use iptv_library::Playlist;

use crate::library::{Snapshot, cancel_running, install, replace_running};

pub(super) async fn refresh_cache(owner: &Rc<crate::Runtime>) -> Result<(), StoreError> {
    let snapshot = crate::library::snapshot(owner).await?;
    install(owner, snapshot);
    changed(owner);
    Ok(())
}

/// A committed mutation must retain its cleanup even if a subsequent read fails.
async fn refresh_after_commit(owner: &Rc<crate::Runtime>, patch: impl FnOnce(&mut Snapshot)) {
    owner.catalog.library_snapshot().with(|snapshot| {
        if let Some(snapshot) = snapshot.borrow_mut().as_mut() {
            patch(snapshot);
        }
    });
    changed(owner);
    if let Err(error) = refresh_cache(owner).await {
        log::warn!("iptv library: change saved but metadata refresh failed: {error}");
        owner.emit(crate::RuntimeEvent::Notify(
            "Change saved; library details could not be refreshed.",
        ));
    }
}

pub fn playlists(owner: &Rc<crate::Runtime>) -> Result<Vec<Playlist>, crate::Error> {
    crate::library::playlists(owner)
}

pub fn policy(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
) -> Result<crate::model::SourcePolicy, crate::Error> {
    crate::library::policy(owner, id)
}

pub(super) async fn update_policy(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    incarnation: Option<&str>,
    access: crate::parental::Snapshot,
    edit: impl FnOnce(&mut crate::model::SourcePolicy) + Send + 'static,
) -> Result<(crate::model::SourcePolicy, bool), StoreError> {
    let (policy, visibility_changed) =
        crate::library::update_policy(owner, id, incarnation.map(str::to_owned), access, edit)
            .await?;
    #[cfg(feature = "test-support")]
    if incarnation.is_some() {
        crate::boundary_delay::wait_for_hold("playlist_visibility", "write").await;
    }
    refresh_after_commit(owner, |snapshot| {
        if incarnation.is_none_or(|expected| {
            snapshot
                .details
                .get(&id)
                .is_some_and(|source| source.incarnation == expected)
        }) && let Some(playlist) = snapshot.playlists.iter_mut().find(|p| p.id == id)
        {
            playlist.policy = policy;
        }
    })
    .await;
    Ok((policy, visibility_changed))
}

/// Persists the shown identity without delaying navigation.
pub(super) fn remember_shown(owner: &Rc<crate::Runtime>, id: SourceId) {
    let saved = crate::library::remember_shown(owner, id);
    owner.spawn(async move {
        if let Err(error) = saved.await {
            log::warn!("iptv data: could not remember the shown playlist: {error}");
        }
    });
}

fn changed(owner: &Rc<crate::Runtime>) {
    owner.emit(crate::RuntimeEvent::LibraryChanged);
}

/// Prepares a stored import, its cancellation ticket, and its activity reporter.
/// With `edit`, `stored.source` holds new details to try and only saves
/// them if they import.
pub(super) fn prepare_import(
    owner: &Rc<crate::Runtime>,
    stored: StoredSource,
    purpose: Purpose,
    edit: bool,
) -> (Job, CancelToken, impl Fn(Update) + 'static) {
    let id = stored.id;
    let expected = stored.incarnation.clone();
    let services = owner.services();
    // A mode switch can replace a still-running job for this source.
    replace_running(owner, id);
    let due = !matches!(
        purpose,
        Purpose::Startup | Purpose::Switch | Purpose::Combined
    ) || owner.catalog.library_snapshot().with(|snapshot| {
        let snapshot = snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else {
            return true;
        };
        let Some(playlist) = snapshot.playlists.iter().find(|playlist| playlist.id == id) else {
            return true;
        };
        let Some(status) = snapshot.imports.get(&id) else {
            return true;
        };
        status.last_success_at.is_none()
            || playlist.policy.due(
                crate::time::now_unix(),
                status.last_attempt_at,
                matches!(purpose, Purpose::Startup | Purpose::Combined),
            )
    });
    if due {
        owner
            .imports
            .attempts
            .with(|a| a.borrow_mut().insert(id, crate::time::now_unix()));
    }
    log::info!(
        "iptv data: {purpose:?} of source {} ({:?})",
        id.0,
        stored.source.kind()
    );
    let ticket = owner.imports.tickets.with(|t| {
        t.set(t.get() + 1);
        t.get()
    });
    let current = {
        let owner = owner.clone();
        move || {
            owner
                .imports
                .imports
                .with(|r| r.borrow().get(&id).is_some_and(|(at, _)| *at == ticket))
        }
    };
    // A file changed by these details: once they import or not, the one
    // no playlist uses any more is let go (#551).
    let origins = if edit {
        vec![
            crate::library::load(owner, id)
                .and_then(|old| crate::picked_files::origin_of(&old.source.config)),
            crate::picked_files::origin_of(&stored.source.config),
        ]
    } else {
        Vec::new()
    };
    let job = Job {
        source: stored.source,
        epg_url: None,
        stored: Some(id),
        purpose,
        edit,
    };
    let token = CancelToken::new();
    owner
        .imports
        .imports
        .with(|r| r.borrow_mut().insert(id, (ticket, token.clone())));
    crate::library::set_activity(
        owner,
        id,
        Some(if edit {
            Activity::Checking(None)
        } else {
            Activity::Running(None)
        }),
    );
    let reporting = owner.clone();
    (job, token, move |update| {
        let owner = &reporting;
        if matches!(update, Update::Done(_)) {
            owner.spawn(crate::favorites::refresh_vod_availability(owner));
            crate::picked_files::release_unused(owner, origins.clone());
        }
        if !current() {
            // Canceled or replaced by a newer import of it, which reports.
            if matches!(update, Update::Done(_)) {
                changed(owner);
            }
            return;
        }
        let activity = match update {
            Update::Progress(p) if edit => Activity::Checking(Some(p)),
            Update::Progress(p) => Activity::Running(Some(p)),
            Update::Done(Err(f)) if edit => {
                log::warn!("iptv data: the new details did not import ({f:?}); the old ones stay");
                owner.imports.imports.with(|r| r.borrow_mut().remove(&id));
                changed(owner);
                Activity::Rejected(f)
            }
            Update::Done(result) => {
                match &result {
                    Ok(counts) => log::info!("iptv data: refreshed {counts:?}"),
                    Err(f) => {
                        log::warn!("iptv data: refresh failed ({f:?}); the stored data stays")
                    }
                }
                owner.imports.imports.with(|r| r.borrow_mut().remove(&id));
                changed(owner);
                if let Err(failure) = &result {
                    // The import records the precise kind of a failed
                    // download; one refused before it ran (a full queue)
                    // or one saving it is recorded here, so the store never
                    // keeps an older failure's kind for this attempt.
                    let unrecorded =
                        matches!(failure.kind, FailureKind::Busy | FailureKind::Storage);
                    let owner = owner.clone();
                    let services = services.clone();
                    let expected = expected.clone();
                    owner.clone().spawn(async move {
                        if unrecorded {
                            let recorded = services
                                .catalog()
                                .record_import_failure_if_current(
                                    id,
                                    expected,
                                    crate::model::ImportErrorKind::Other,
                                )
                                .await;
                            if let Err(error) = recorded {
                                log::warn!("iptv library: failure not recorded: {error}");
                            }
                        }
                        if !services.is_current() {
                            return;
                        }
                        // The snapshot must not keep showing an older
                        // failure's kind.
                        if let Err(error) = refresh_cache(&owner).await {
                            log::warn!("iptv library: failure recorded, details stale: {error}");
                        }
                    });
                }
                Activity::Done(result)
            }
        };
        crate::library::set_activity(owner, id, Some(activity));
    })
}

/// Stored playlist `id` with its details (secrets included: for the
/// details form only, never shown or logged).
pub use crate::library::source_details;

/// Capture at dispatch, before the import task or writer can be delayed. Only
/// a headless caller without a snapshot may resolve the identity from disk.
/// An absent row in an installed snapshot must stay absent for this request.
pub(super) fn mutation_incarnation(
    owner: &crate::Runtime,
    id: SourceId,
) -> impl Future<Output = Result<String, crate::error::AdapterError>> + use<> {
    let displayed = owner.catalog.library_snapshot().with(|snapshot| {
        snapshot.borrow().as_ref().map(|library| {
            library
                .details
                .get(&id)
                .map(|source| source.incarnation.clone())
        })
    });
    let lookup = displayed.is_none().then(|| {
        owner
            .services()
            .read(move |store| store.source_incarnation(id))
    });
    async move {
        match lookup {
            Some(read) => read.await,
            None => displayed
                .flatten()
                .ok_or(crate::error::AdapterError::SourceNotFound(id)),
        }
    }
}

pub(super) async fn rename(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    name: &str,
) -> Result<(), StoreError> {
    let name = name.to_owned();
    let saved_name = name.clone();
    let expected = mutation_incarnation(owner, id).await?;
    crate::library::rename_source(owner, id, expected.clone(), name).await?;
    refresh_after_commit(owner, |snapshot| {
        if snapshot
            .details
            .get(&id)
            .is_none_or(|s| s.incarnation != expected)
        {
            return;
        }
        if let Some(playlist) = snapshot.playlists.iter_mut().find(|p| p.id == id) {
            playlist.name = saved_name.clone();
        }
        if let Some(source) = snapshot.details.get_mut(&id) {
            source.source.name = saved_name;
        }
    })
    .await;
    Ok(())
}

/// Saves `order` as the playlists' hand order and puts the snapshot in it.
pub(super) async fn reorder(
    owner: &Rc<crate::Runtime>,
    order: Vec<SourceId>,
) -> Result<(), StoreError> {
    crate::library::reorder_sources(owner, order.clone()).await?;
    refresh_after_commit(owner, |snapshot| {
        let at = |id: SourceId| order.iter().position(|o| *o == id).unwrap_or(usize::MAX);
        snapshot.playlists.sort_by_key(|p| at(p.id));
    })
    .await;
    Ok(())
}

/// The playlists' order changed: the library's readers look again.
pub(super) fn order_changed(owner: &Rc<crate::Runtime>) {
    changed(owner);
}

/// Synchronous snapshot incarnation lookup for FIFO writer submissions.
/// An absent row in an installed snapshot stays absent so queued writes cannot
/// adopt a replacement that reused the same numeric ID.
pub(super) enum CapturedIncarnation {
    NoSnapshot,
    Present(String),
    Missing,
}

pub(super) fn captured_incarnation(owner: &crate::Runtime, id: SourceId) -> CapturedIncarnation {
    owner.catalog.library_snapshot().with(|snapshot| {
        let snapshot = snapshot.borrow();
        let Some(library) = snapshot.as_ref() else {
            return CapturedIncarnation::NoSnapshot;
        };
        match library.details.get(&id) {
            Some(source) => CapturedIncarnation::Present(source.incarnation.clone()),
            None => CapturedIncarnation::Missing,
        }
    })
}

pub(super) fn incarnation_matches(owner: &crate::Runtime, id: SourceId, expected: &str) -> bool {
    match captured_incarnation(owner, id) {
        CapturedIncarnation::NoSnapshot => true,
        CapturedIncarnation::Present(current) => current == expected,
        CapturedIncarnation::Missing => false,
    }
}

/// Saves a changed guide configuration and refreshes the library metadata.
pub(super) async fn edit_guides(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    edit: &guides::Edit,
) -> Result<bool, StoreError> {
    let expected = mutation_incarnation(owner, id).await?;
    edit_guides_if_current(owner, id, expected, edit).await
}

pub(super) async fn edit_guides_if_current(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    expected: String,
    edit: &guides::Edit,
) -> Result<bool, StoreError> {
    let write = GuideSourceWrite::begin(owner, id);
    let edited = crate::library::edit_guides(owner, id, expected.clone(), edit.clone()).await?;
    let still_current = incarnation_matches(owner, id, &expected);
    if edited && still_current {
        super::guides_changed(owner, id, write.revision);
    }
    drop(write);
    if edited && still_current {
        refresh_after_commit(owner, |_| {}).await;
    }
    Ok(edited)
}

/// A viewer update can be admitted before the edit's store reply, but its
/// download must wait until committed edits have invalidated the old guide.
struct GuideSourceWrite<'a> {
    owner: &'a crate::Runtime,
    source: SourceId,
    revision: u64,
}

impl<'a> GuideSourceWrite<'a> {
    fn begin(owner: &'a crate::Runtime, source: SourceId) -> Self {
        let revision = owner
            .imports
            .guide_source_writes
            .borrow_mut()
            .entry(source)
            .or_default()
            .begin();
        Self {
            owner,
            source,
            revision,
        }
    }
}

impl Drop for GuideSourceWrite<'_> {
    fn drop(&mut self) {
        let mut writes = self.owner.imports.guide_source_writes.borrow_mut();
        if let Some(writes) = writes.get_mut(&self.source) {
            writes.finish();
        }
    }
}

pub(super) async fn delete(owner: &Rc<crate::Runtime>, id: SourceId) -> Result<String, StoreError> {
    let expected = mutation_incarnation(owner, id).await?;
    cancel_running(owner, id);
    // Every favorite edit made before the delete reaches the store before
    // the playlist's favorites go with it; meanwhile they show nowhere.
    if !crate::favorites::begin_leaving(owner, id).await {
        crate::favorites::end_leaving(owner, id, false);
        return Err(
            crate::error::AdapterError::Unavailable(crate::favorites::DELETE_NOT_DONE).into(),
        );
    }
    let deleted = crate::library::delete_source(owner, id, expected.clone()).await;
    crate::favorites::end_leaving(owner, id, deleted.is_ok());
    deleted?;
    // Clear the old overrides before LibraryChanged can install a new
    // playlist under this ID. Its own later edits must survive the reload.
    if owner
        .playlist_incarnation(id)
        .is_none_or(|current| current == expected)
        && let Err(error) = crate::settings::forget_playlist(owner, id)
    {
        log::warn!("iptv data: the deleted playlist's settings stay: {error}");
    }
    refresh_after_commit(owner, |snapshot| {
        if snapshot
            .details
            .get(&id)
            .is_some_and(|s| s.incarnation != expected)
        {
            return;
        }
        snapshot.playlists.retain(|p| p.id != id);
        snapshot.details.remove(&id);
        snapshot.imports.remove(&id);
        if snapshot.active == Some(id) {
            snapshot.active = None;
        }
    })
    .await;
    crate::favorites::refresh_vod_availability(owner).await;
    log::info!("iptv data: deleted source {}", id.0);
    if owner.playlist_incarnation(id).is_none() {
        owner.emit(crate::RuntimeEvent::ForgetSource(id));
    }
    if owner.playlist_incarnation(id).is_none() {
        crate::library::set_activity(owner, id, None);
    }
    changed(owner);
    Ok(expected)
}
