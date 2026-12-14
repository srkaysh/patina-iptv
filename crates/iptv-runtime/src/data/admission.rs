use super::*;
use crate::Runtime;
use crate::model::{StoreError, StoredSource};
use futures_channel::oneshot;
use iptv_library::SourceId;
use iptv_providers::model::{Source, SourceConfig};
use std::rc::Rc;

pub async fn set_policy(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    policy: crate::model::SourcePolicy,
) -> Result<(), StoreError> {
    update_policy(owner, id, move |stored| *stored = policy).await
}

/// Edit the latest stored policy on the library writer, preserving other controls.
pub async fn update_policy(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    edit: impl FnOnce(&mut crate::model::SourcePolicy) + Send + 'static,
) -> Result<(), StoreError> {
    let access = owner.parental_snapshot();
    let expected = library::mutation_incarnation(owner, id).await?;
    let (policy, visibility_changed) =
        library::update_policy(owner, id, Some(&expected), access, edit).await?;
    if visibility_changed {
        crate::favorites::refresh_vod_availability(owner).await;
        if same_incarnation(owner, id, &expected) {
            apply_visibility(owner, id, policy.enabled)?;
        }
    }
    Ok(())
}

fn apply_visibility(owner: &Rc<Runtime>, id: SourceId, enabled: bool) -> Result<(), StoreError> {
    // Ignore a policy superseded during the library reload.
    if !library::policy(owner, id).is_ok_and(|current| current.enabled == enabled) {
        return Ok(());
    }
    if combined::active(owner) {
        if !enabled {
            crate::library::cancel_running(owner, id);
        }
        rebuild_combined(owner);
        if enabled
            && combined::part(owner, id).is_none_or(|part| part.source_authority().is_none())
            && !crate::library::pending_import(owner, id)
                .is_some_and(|job| job.stored_catalog_generation.get() == Some(generation(owner)))
            && let Some(source) = crate::library::load(owner, id)
        {
            run_import(owner, source, Purpose::Combined, false);
        }
        return Ok(());
    }
    if !enabled {
        crate::library::cancel_running(owner, id);
        if owner.catalog.shown_source() == Some(id) {
            let next = crate::library::newest(owner)?;
            note_switch_committed(owner);
            show_nothing(owner);
            match next {
                Some(next) => run_import(owner, next, Purpose::Switch, false),
                None => owner.emit(crate::RuntimeEvent::OpenPlaylists),
            }
        }
    } else if owner.catalog.shown_source().is_none()
        && let Some(source) = crate::library::load(owner, id)
    {
        note_switch_committed(owner);
        run_import(owner, source, Purpose::Switch, false);
    }
    Ok(())
}

/// A visibility change was refused by the writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistVisibilityError {
    SettingsLocked,
    SaveFailed,
}

/// Completion of a visibility request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistVisibilityOutcome {
    /// The request's value was saved or already present.
    Saved,
    /// A newer request replaced the value before it reached the writer.
    Superseded,
}

type VisibilityResult = Result<PlaylistVisibilityOutcome, PlaylistVisibilityError>;
type VisibilityKey = (SourceId, String);

pub(crate) struct PendingVisibility {
    wanted: bool,
    access: crate::parental::Snapshot,
    requests: Vec<VisibilityRequest>,
}

struct VisibilityRequest {
    wanted: bool,
    reply: oneshot::Sender<VisibilityResult>,
    outcome: Option<VisibilityResult>,
}

impl PendingVisibility {
    fn settle_through(&mut self, count: usize, value: bool, outcome: VisibilityResult) {
        for request in &mut self.requests[..count] {
            request.outcome.get_or_insert(if request.wanted == value {
                outcome
            } else {
                Ok(PlaylistVisibilityOutcome::Superseded)
            });
        }
    }
}

struct VisibilitySave {
    owner: Rc<Runtime>,
    key: VisibilityKey,
    active: bool,
}

impl VisibilitySave {
    fn take_pending(&mut self) -> Option<PendingVisibility> {
        self.active = false;
        self.owner
            .catalog
            .playlist_visibility
            .borrow_mut()
            .remove(&self.key)
    }
}

impl Drop for VisibilitySave {
    fn drop(&mut self) {
        if self.active && self.take_pending().is_some() {
            self.owner.emit(crate::RuntimeEvent::LibraryChanged);
        }
    }
}

/// Playlist rows reflect pending visibility while the guide uses saved policies.
pub fn playlist_visibility_rows(owner: &Rc<Runtime>) -> Vec<Playlist> {
    let mut rows = playlists(owner).unwrap_or_default();
    let pending = owner.catalog.playlist_visibility.borrow();
    for ((id, incarnation), request) in pending.iter() {
        if same_incarnation(owner, *id, incarnation)
            && let Some(row) = rows.iter_mut().find(|row| row.id == *id)
        {
            row.policy.enabled = request.wanted;
        }
    }
    rows
}

pub(crate) fn is_disable_pending(owner: &Runtime, id: SourceId, incarnation: &str) -> bool {
    owner
        .catalog
        .playlist_visibility
        .borrow()
        .iter()
        .any(|((pending_id, pending_inc), req)| {
            *pending_id == id && pending_inc == incarnation && !req.wanted
        })
}

fn same_incarnation(owner: &Runtime, id: SourceId, expected: &str) -> bool {
    owner.playlist_incarnation(id).as_deref() == Some(expected)
}

/// Flip the latest requested visibility, even during a pending save.
pub fn toggle_playlist_visibility(
    owner: &Rc<Runtime>,
    id: SourceId,
) -> impl Future<Output = VisibilityResult> + use<> {
    request_visibility(owner, id, |visible| !visible)
}

/// Hide the playlist through the same writer as the visibility checkboxes.
pub fn hide_playlist(
    owner: &Rc<Runtime>,
    id: SourceId,
) -> impl Future<Output = VisibilityResult> + use<> {
    request_visibility(owner, id, |_| false)
}

fn request_visibility(
    owner: &Rc<Runtime>,
    id: SourceId,
    change: fn(bool) -> bool,
) -> impl Future<Output = VisibilityResult> + use<> {
    let (done, result) = oneshot::channel();
    if owner.has_tasks()
        && let Ok(policy) = library::policy(owner, id)
        && let Some(source) = crate::library::load(owner, id)
    {
        let initial = policy.enabled;
        let key = (id, source.incarnation);
        let access = owner.parental_snapshot();
        let mut pending = owner.catalog.playlist_visibility.borrow_mut();
        let entry = pending
            .entry(key.clone())
            .or_insert_with(|| PendingVisibility {
                wanted: initial,
                access: access.clone(),
                requests: Vec::new(),
            });
        let start = entry.requests.is_empty();
        entry.wanted = change(entry.wanted);
        entry.access = access;
        entry.requests.push(VisibilityRequest {
            wanted: entry.wanted,
            reply: done,
            outcome: None,
        });
        drop(pending);
        if start {
            let save = VisibilitySave {
                owner: owner.clone(),
                key,
                active: true,
            };
            owner.spawn(async move {
                save_visibility(save, initial).await;
            });
        }
        owner.emit(crate::RuntimeEvent::LibraryChanged);
    }
    async move {
        result
            .await
            .unwrap_or(Err(PlaylistVisibilityError::SaveFailed))
    }
}

async fn save_visibility(mut save: VisibilitySave, initial: bool) {
    let owner = &save.owner;
    let key = &save.key;
    let (id, incarnation) = (key.0, key.1.as_str());
    let mut saved = initial;
    let mut wrote = false;
    let saved_outcome = Ok(PlaylistVisibilityOutcome::Saved);
    loop {
        let (wanted, revision, access) = {
            let pending = owner.catalog.playlist_visibility.borrow();
            let entry = &pending[key];
            (entry.wanted, entry.requests.len(), entry.access.clone())
        };
        if wanted != saved {
            match library::update_policy(owner, id, Some(incarnation), access, move |p| {
                p.enabled = wanted;
            })
            .await
            {
                Ok((policy, _)) => {
                    saved = policy.enabled;
                    wrote = true;
                    owner
                        .catalog
                        .playlist_visibility
                        .borrow_mut()
                        .get_mut(key)
                        .expect("visibility worker owns its key")
                        .settle_through(revision, saved, saved_outcome);
                    continue;
                }
                Err(error) => {
                    let error = visibility_error(error);
                    let current = {
                        let mut pending = owner.catalog.playlist_visibility.borrow_mut();
                        let entry = pending
                            .get_mut(key)
                            .expect("visibility worker owns its key");
                        entry.settle_through(revision, wanted, Err(error));
                        // A new request may hold a fresh parental grant even
                        // when it wants the same value as the denied request.
                        if entry.requests.len() != revision {
                            false
                        } else {
                            entry.wanted = saved;
                            true
                        }
                    };
                    if !current {
                        continue;
                    }
                    owner.emit(crate::RuntimeEvent::LibraryChanged);
                }
            }
        }
        if wrote {
            crate::favorites::refresh_vod_availability(owner).await;
        }
        let mut pending = owner.catalog.playlist_visibility.borrow_mut();
        let entry = pending
            .get_mut(key)
            .expect("visibility worker owns its key");
        if entry.wanted == saved {
            entry.settle_through(entry.requests.len(), saved, saved_outcome);
            break;
        }
    }
    // Apply the final saved choice, even if it matches the starting value.
    let current = same_incarnation(owner, id, incarnation);
    let pending = save.take_pending().expect("visibility worker owns its key");
    let owner = &save.owner;
    let applied = if wrote && current {
        apply_visibility(owner, id, saved).map_err(visibility_error)
    } else {
        Ok(())
    };
    owner.emit(crate::RuntimeEvent::LibraryChanged);
    for request in pending.requests {
        let outcome = request
            .outcome
            .expect("final visibility settles every request");
        let result = match outcome {
            Ok(PlaylistVisibilityOutcome::Saved) => applied.and(outcome),
            _ => outcome,
        };
        let _ = request.reply.send(result);
    }
}

fn visibility_error(error: StoreError) -> PlaylistVisibilityError {
    log::warn!("iptv library: playlist visibility could not be saved: {error}");
    if error.settings_locked() {
        PlaylistVisibilityError::SettingsLocked
    } else {
        PlaylistVisibilityError::SaveFailed
    }
}

pub(super) fn next_switch_ticket(
    owner: &crate::Runtime,
    intent: crate::import_state::SwitchIntent,
) -> u64 {
    let ticket = owner.imports.switch_ticket.get().wrapping_add(1).max(1);
    owner.imports.switch_ticket.set(ticket);
    owner.imports.switch_intent.set(intent);
    ticket
}

pub(super) fn note_switch_committed(owner: &crate::Runtime) -> u64 {
    let committed = owner.imports.switch_committed.get().wrapping_add(1).max(1);
    owner.imports.switch_committed.set(committed);
    committed
}

/// Shows stored playlist `id`: its stored channels and guide at once,
/// refreshed in the background as at startup.
pub fn switch_to(owner: &Rc<crate::Runtime>, id: SourceId) {
    let Some(expected) = owner.playlist_incarnation(id) else {
        return;
    };
    if library::policy(owner, id).is_ok_and(|p| !p.enabled) {
        return;
    }
    let ticket = next_switch_ticket(owner, crate::import_state::SwitchIntent::Single);
    let services = owner.services();
    owner.spawn({
        let owner = owner.clone();
        async move {
            if crate::favorites::flush(&owner).await {
                if !services.is_current() || owner.imports.switch_ticket.get() != ticket {
                    return;
                }
                if !same_incarnation(&owner, id, &expected) {
                    return;
                }
                switch_to_ready(&owner, id);
            } else {
                if !services.is_current() || owner.imports.switch_ticket.get() != ticket {
                    return;
                }
                owner.emit(crate::RuntimeEvent::Notify(
                    "Recent changes could not be saved; try again",
                ));
            }
        }
    });
}
pub(super) fn switch_to_ready(owner: &Rc<crate::Runtime>, id: SourceId) {
    if library::policy(owner, id).is_ok_and(|p| !p.enabled) {
        return;
    }
    let generation_claimed_by_other = owner
        .imports
        .generation_owner
        .get()
        .is_some_and(|other| other != id);
    let already_loaded_or_running = combined::single(owner).is_some_and(|s| s.source == id)
        || (crate::library::running(owner, id) && !generation_claimed_by_other);
    if !combined::active(owner)
        && owner.catalog.shown_source() == Some(id)
        && already_loaded_or_running
    {
        note_switch_committed(owner);
        persist_browsing_mode(owner, false);
        return;
    }
    let Some(stored) = crate::library::load(owner, id) else {
        return;
    };
    note_switch_committed(owner);
    leave_combined(owner);
    // A refresh of it in the background gives way to the shown one.
    crate::library::replace_running(owner, id);
    run_import(owner, stored, Purpose::Switch, false);
}

/// Downloads stored playlist `id` again (unless that already runs): the
/// shown one in place, another one into the store only.
pub fn refresh(owner: &Rc<crate::Runtime>, id: SourceId) {
    if crate::library::running(owner, id) {
        return;
    }
    let Some(stored) = crate::library::load(owner, id) else {
        return;
    };
    run_import(owner, stored, refresh_purpose(owner, id), false);
}

/// The shown playlist refreshes in place, another one into the store only.
pub(super) fn refresh_purpose(owner: &Rc<crate::Runtime>, id: SourceId) -> Purpose {
    if combined::active(owner) {
        Purpose::Background
    } else if owner.catalog.shown_source() == Some(id) {
        Purpose::Refresh
    } else {
        Purpose::Background
    }
}

/// Refreshes every stored playlist (each one not refreshing already).
pub fn refresh_all(owner: &Rc<crate::Runtime>) {
    match playlists(owner) {
        Ok(all) => all
            .iter()
            .filter(|p| p.policy.enabled)
            .for_each(|p| refresh(owner, p.id)),
        Err(e) => log::warn!("iptv data: the store is unavailable: {e}"),
    }
}

/// Activates synced playlists after a device-sync commit: cancels stale running
/// imports for updated sources, switches to the first synced playlist when
/// nothing is shown yet (e.g. first-run setup), and refreshes the rest.
#[cfg(feature = "native")]
pub(crate) fn activate_after_sync(
    owner: &Rc<crate::Runtime>,
    added: &[SourceId],
    updated: &[SourceId],
) {
    for &id in updated {
        crate::library::replace_running(owner, id);
    }
    activate_import(owner, added, refresh_all);
}

/// A backup adds playlists without touching the existing providers.
#[cfg(feature = "native")]
pub(crate) fn activate_added(owner: &Rc<crate::Runtime>, added: &[SourceId]) {
    activate_import(owner, added, |owner| {
        for &id in added {
            refresh(owner, id);
        }
    });
}

#[cfg(feature = "native")]
fn activate_import(
    owner: &Rc<crate::Runtime>,
    added: &[SourceId],
    refresh_sources: impl FnOnce(&Rc<crate::Runtime>),
) {
    if owner.catalog.shown_source().is_none() && !combined::active(owner) {
        let first = added
            .first()
            .copied()
            .or_else(|| crate::library::newest(owner).ok().flatten().map(|s| s.id));
        if let Some(id) = first
            && let Some(stored) = crate::library::load(owner, id)
        {
            // The placeholder guide must not pass for the library while its
            // channels download, or after they failed to.
            note_switch_committed(owner);
            show_nothing(owner);
            run_import(owner, stored, Purpose::Switch, false);
        }
    }
    refresh_sources(owner);
    if combined::active(owner) {
        super::schedule_view::rebuild_combined(owner);
    }
}

/// A document picker can return after the original source was replaced.
pub fn try_details_if_current(
    owner: &Rc<Runtime>,
    id: SourceId,
    incarnation: &str,
    source: Source,
) {
    if !same_incarnation(owner, id, incarnation) {
        crate::picked_files::release_unused(
            owner,
            [crate::picked_files::origin_of(&source.config)],
        );
        return;
    }
    try_details(owner, id, source);
}

pub fn try_details(owner: &Rc<crate::Runtime>, id: SourceId, source: Source) {
    let Some(mut stored) = crate::library::load(owner, id) else {
        return;
    };
    // Only the details change; the name is the stored one.
    stored.source.config = source.config;
    crate::library::replace_running(owner, id);
    run_import(owner, stored, refresh_purpose(owner, id), true);
}

/// Sets the User-Agent of playlist `id` (`None`: the app's own), tried
/// like other new details.
pub fn set_user_agent(owner: &Rc<crate::Runtime>, id: SourceId, user_agent: Option<String>) {
    let Some(mut source) = source_details(owner, id) else {
        return;
    };
    match &mut source.config {
        SourceConfig::M3u(c) => c.user_agent = user_agent,
        SourceConfig::Xtream(c) => c.user_agent = user_agent,
        SourceConfig::Stalker(_) | SourceConfig::Emby(_) => return,
    }
    try_details(owner, id, source);
}

pub async fn rename(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    name: &str,
) -> Result<(), StoreError> {
    library::rename(owner, id, name).await?;
    if combined::active(owner) {
        rebuild_combined(owner);
    }
    Ok(())
}

/// Puts the playlists in `order` (their hand order); lists showing
/// several follow it unless they sort by name.
pub async fn reorder(owner: &Rc<crate::Runtime>, order: Vec<SourceId>) -> Result<(), StoreError> {
    library::reorder(owner, order).await?;
    order_changed(owner);
    Ok(())
}

/// The playlists' order changed (arranged, or `playlists.sort`
/// switched): lists showing several follow.
pub fn order_changed(owner: &Rc<crate::Runtime>) {
    library::order_changed(owner);
    if combined::active(owner) {
        rebuild_combined(owner);
    }
}

/// Changes the guide sources of playlist `id`; false when `edit` changes
/// nothing. The guide on screen is checked again once the edits settle
/// (changed feeds are downloaded); another playlist's when it is shown.
pub async fn edit_guides(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    edit: &guides::Edit,
) -> Result<bool, StoreError> {
    library::edit_guides(owner, id, edit).await
}

/// Changes the guide sources of playlist `id` only if its stored incarnation
/// still matches `expected` (captured before a modal/PIN wait).
pub async fn edit_guides_if_current(
    owner: &Rc<crate::Runtime>,
    id: SourceId,
    expected: &str,
    edit: &guides::Edit,
) -> Result<bool, StoreError> {
    library::edit_guides_if_current(owner, id, expected.to_owned(), edit).await
}

/// The fallback the guide would show after deleting the current playlist.
pub fn next_playlist_after_deletion(owner: &Runtime, id: SourceId) -> Option<String> {
    crate::library::newest_excluding(owner, Some(id))
        .ok()
        .flatten()
        .map(|next| next.source.name)
}

/// Deletes stored playlist `id` with its channels, guide and favorites.
/// The shown one gives way to the newest other playlist, or to the
/// first-run state when none is left.
pub async fn delete(owner: &Rc<crate::Runtime>, id: SourceId) -> Result<(), StoreError> {
    let generation = generation(owner);
    let origin = crate::library::load(owner, id)
        .and_then(|stored| crate::picked_files::origin_of(&stored.source.config));
    let deleted = match library::delete(owner, id).await {
        Ok(incarnation) => incarnation,
        Err(error) => {
            keep_guide_check(owner, id, generation, None);
            return Err(error);
        }
    };
    crate::picked_files::release_unused(owner, [origin]);
    if combined::active(owner) {
        remove_combined_source(owner, id, &deleted);
        let remaining = playlists(owner)?;
        if let [only] = remaining.as_slice()
            && only.policy.enabled
        {
            leave_combined_to_single(owner, only.id).await;
            return Ok(());
        }
        // Keep the explicitly selected aggregate usable when multiple sources
        // remain (including hidden ones) or when no enabled source is left;
        // the playlist screen still offers Add playlist.
        rebuild_combined(owner);
        return Ok(());
    }
    if playlists(owner)?.is_empty() {
        note_switch_committed(owner);
        show_nothing(owner);
        owner.emit(crate::RuntimeEvent::ClosePlaylists);
        owner.emit(crate::RuntimeEvent::FirstRun);
        return Ok(());
    }
    if owner.catalog.shown_source() != Some(id) {
        return Ok(());
    }
    if combined::single(owner).is_some_and(|shown| {
        shown.source == id
            && shown
                .schedule
                .source_authority()
                .is_some_and(|authority| authority.incarnation() != deleted)
    }) {
        // A replacement is already on screen.
        return Ok(());
    }
    // The deleted catalog cannot remain the fallback while a switch loads,
    // or if that switch fails. Clear it and stop its playback immediately.
    note_switch_committed(owner);
    show_nothing(owner);
    match crate::library::newest(owner)? {
        Some(next) => run_import(owner, next, Purpose::Switch, false),
        None => {
            owner.emit(crate::RuntimeEvent::ClosePlaylists);
            if playlists(owner)?.is_empty() {
                owner.emit(crate::RuntimeEvent::FirstRun);
            } else {
                owner.emit(crate::RuntimeEvent::OpenPlaylists);
            }
        }
    }
    Ok(())
}

pub(super) fn run_import(owner: &Rc<Runtime>, source: StoredSource, purpose: Purpose, edit: bool) {
    let (job, cancel, report) = library::prepare_import(owner, source, purpose, edit);
    start_import_with(owner, job, cancel, owner.services(), report);
}

pub fn start(owner: &std::rc::Rc<crate::Runtime>) {
    start_library(owner, false);
}

/// Retry the startup library read after a user has addressed a storage failure.
pub fn retry_startup(owner: &std::rc::Rc<crate::Runtime>) {
    start_library(owner, true);
}

pub(super) fn start_library(owner: &std::rc::Rc<crate::Runtime>, recovering: bool) {
    let startup_ticket = owner
        .imports
        .startup_generation
        .get()
        .wrapping_add(1)
        .max(1);
    owner.imports.startup_generation.set(startup_ticket);
    let _switch_ticket = next_switch_ticket(owner, crate::import_state::SwitchIntent::Startup);
    let committed_ticket = note_switch_committed(owner);
    combined::reset_single(owner);
    crate::library::reset_imports(owner);
    let started = crate::time::Instant::now();
    let services = owner.services();
    let startup = crate::commands::startup_library(&services);
    owner.spawn({
        let owner = owner.clone();
        async move {
            let is_current = || {
                services.is_current() && owner.imports.startup_generation.get() == startup_ticket
            };
            let transition_current =
                || is_current() && owner.imports.switch_committed.get() == committed_ticket;
            let mut startup = startup.await;
            if !is_current() {
                return;
            }
            if startup.is_ok()
                && services.ports().file_storage
                && crate::backup::take_resumed_settings_dirty(owner.data_dir())
            {
                owner.load_settings();
                owner.emit(crate::RuntimeEvent::SettingsChanged);
            }
            startup = match startup {
                Ok(snapshot) if recovering => {
                    async {
                        // The startup writer and the parental reader have separate
                        // backoffs. Prepare the reader before resuming library work.
                        services.read_at_startup(|_| Ok(())).await?;
                        owner.parental_refresh().await.map_err(|_| {
                            crate::Error::unavailable(iptv_core::message::key(
                                "Parental settings are unavailable",
                            ))
                        })?;
                        Ok(snapshot)
                    }
                    .await
                }
                result => result,
            };
            if !is_current() {
                return;
            }
            let startup = startup.map(|(source, combined, any, snapshot)| {
                let stored: Vec<_> = snapshot.playlists.iter().map(|p| p.id).collect();
                crate::library::install(&owner, snapshot);
                // A deletion whose settings save was lost must not hand its
                // playlist's own settings to a new playlist with its id.
                if let Err(error) = crate::settings::forget_import_switches(&owner, None, &stored) {
                    log::warn!("iptv data: deleted playlists' settings stay: {error}");
                }
                (source, combined, any)
            });
            if startup.is_ok() {
                services.mark(
                    "store opened",
                    format_args!("{} ms", started.elapsed().as_millis()),
                );
                if recovering {
                    owner.emit(crate::RuntimeEvent::StoreStartupRecovered);
                }
                crate::picked_files::release_stale(&owner);
            }
            #[cfg(feature = "test-support")]
            crate::boundary_delay::wait_for_hold("startup_library", "present").await;
            if !is_current() {
                return;
            }
            match startup {
                Ok((_, true, _)) => {
                    start_combined(&owner, services.clone(), startup_ticket, committed_ticket);
                }
                Ok((Some(stored), false, _)) => {
                    if transition_current() {
                        opening::begin(&owner, &stored).await;
                        if transition_current() {
                            run_import(&owner, stored, Purpose::Startup, false);
                        }
                    }
                }
                Ok((None, false, true)) => {
                    if transition_current() {
                        show_nothing(&owner);
                        owner.emit(crate::RuntimeEvent::OpenPlaylists);
                    }
                }
                Ok((None, false, false)) => {
                    if transition_current() {
                        owner.emit(crate::RuntimeEvent::FirstRun);
                    }
                }
                Err(error) => {
                    log::warn!("iptv data: store unavailable ({error})");
                    owner.emit(crate::RuntimeEvent::StoreStartupFailed {
                        path: services.file_database_path(),
                        error,
                    });
                    return;
                }
            }
            crate::library::start_scheduler(&owner);
        }
    });
}

/// A new generation owns the guide: older imports no longer show and
/// their guide timers stop. What `shown`, the playlist on screen, is owed
/// by then stays owed: the import that begins the generation may fail and
/// leave it there (`GuideChecks::clear`).
pub(super) fn next_generation(owner: &std::rc::Rc<crate::Runtime>, shown: Option<SourceId>) -> u64 {
    owner.cancel_guide_checks_keeping(shown);
    owner.imports.generation_owner.set(None);
    owner.imports.generation.with(|g| {
        g.set(g.get() + 1);
        g.get()
    })
}
