//! Named shell operations; mutable cells never cross the runtime boundary.
use crate::Runtime;
use crate::data::Update;
use iptv_core::add_playlist::{FailureKind, ImportFailure, ImportId};
use iptv_guide::playback::ResolutionAuthority;
use iptv_import::CancelToken;
use iptv_library::SourceId;
use std::{future::Future, rc::Rc};

pub use crate::parental::gate::ExternalPlaybackAuthorization;

impl Runtime {
    /// Observe store contention without opening connections or starting workers.
    /// Counts are instantaneous per lane; this does not acquire a database lock.
    pub fn store_queue_stats(&self) -> [crate::StoreQueueStats; 3] {
        self.store.queue_stats()
    }

    /// Starts a wizard import with a runtime-owned identity and the storage
    /// epoch that accepted the work before constructing its callback.
    pub fn start_wizard_import(
        self: &Rc<Self>,
        job: crate::data::Job,
        on_admitted: impl FnOnce(ImportId, u64),
        on_update: impl Fn(ImportId, Update) + 'static,
    ) -> (ImportId, u64) {
        let ticket = self.imports.wizard_tickets.get().wrapping_add(1).max(1);
        self.imports.wizard_tickets.set(ticket);
        let id = ImportId(ticket);
        let cancel = CancelToken::new();
        let previous = self
            .imports
            .wizard_import
            .replace(Some((id, cancel.clone())));
        if let Some((_, cancel)) = previous {
            cancel.cancel();
        }
        let services = self.services();
        let store_epoch = services.epoch();
        on_admitted(id, store_epoch);
        let refused = if !services.is_current() {
            Some(FailureKind::Unavailable)
        } else if cancel.is_canceled() {
            Some(FailureKind::Canceled)
        } else {
            None
        };
        if let Some(kind) = refused {
            if self.finish_wizard_import(id).is_some() {
                on_update(id, Update::Done(Err(ImportFailure::new(kind))));
            }
            return (id, store_epoch);
        }
        let owner = Rc::downgrade(self);
        // A picked file that did not import is let go (#551).
        let origin = crate::picked_files::origin_of(&job.source.config);
        crate::data::start_import_with(self, job, cancel, services.clone(), move |update| {
            let terminal = matches!(&update, Update::Done(_));
            if terminal && let Some(owner) = owner.upgrade() {
                crate::picked_files::release_unused(&owner, [origin.clone()]);
            }
            if let Some(owner) = owner.upgrade() {
                let current = if terminal {
                    owner.finish_wizard_import(id).is_some()
                } else {
                    owner
                        .imports
                        .wizard_import
                        .borrow()
                        .as_ref()
                        .is_some_and(|(at, _)| *at == id)
                };
                if current && services.is_current() {
                    on_update(id, update);
                }
            }
            #[cfg(feature = "test-support")]
            if terminal {
                services
                    .service()
                    .hooks
                    .wizard_reports_delivered
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        (id, store_epoch)
    }

    pub fn browser_generation(&self) -> u64 {
        self.imports.generation.get()
    }
    pub fn account_limit(&self) -> Option<u32> {
        self.catalog.account_streams()
    }
    pub fn set_foreground(&self, foreground: bool) {
        self.set_foreground_for_external(foreground, None);
    }
    /// The native player chooser backgrounds the guide during a user-approved handoff.
    pub fn set_foreground_for_external(
        &self,
        foreground: bool,
        external: Option<&iptv_core::parental::Target>,
    ) {
        self.lifecycle.foreground().set(foreground);
        if !foreground {
            if let Some(target) = external {
                self.parental_content_transferred(target);
            } else {
                self.parental_backgrounded();
            }
        }
    }
    /// Cancels the import. A wizard with a required guide still needs the
    /// matching terminal reply to distinguish cancellation from a durable add.
    pub fn cancel_wizard_import(&self, id: ImportId, wait_for_commit: bool) {
        let token = if wait_for_commit {
            self.imports
                .wizard_import
                .borrow()
                .as_ref()
                .filter(|(at, _)| *at == id)
                .map(|(_, token)| token.clone())
        } else {
            self.finish_wizard_import(id)
        };
        if let Some(token) = token {
            log::info!("iptv wizard: import {id:?} canceled");
            token.cancel();
        }
    }
    fn finish_wizard_import(&self, id: ImportId) -> Option<CancelToken> {
        let mut running = self.imports.wizard_import.borrow_mut();
        if running.as_ref().is_some_and(|(at, _)| *at == id) {
            running.take().map(|(_, token)| token)
        } else {
            None
        }
    }
    /// Starts a backup operation unless one is running (the user is told).
    pub fn begin_backup(self: &Rc<Self>) -> Option<crate::backup::Busy> {
        crate::backup::Busy::begin(self.clone())
    }

    /// A restore is scheduled for the next launch.
    pub fn restore_is_pending(&self) -> bool {
        crate::backup::is_pending(self.data_dir())
    }

    /// Closes open store connections on this owner, verifies positive corruption,
    /// and moves the corrupt database and WAL/SHM sidecars into `recovered/`.
    pub fn recover_corrupt_start_fresh(
        &self,
    ) -> impl Future<Output = Result<std::path::PathBuf, crate::Error>> + use<> {
        // The store is replaced: the favorites read from it, and edits
        // queued for it, go with it, unwritten.
        crate::favorites::discard(self);
        let services = self.services();
        async move {
            let worker = services.clone();
            worker
                .spawn_blocking(move || {
                    if !services.files().flush(std::time::Duration::from_secs(5)) {
                        return Err(crate::Error::unavailable(iptv_core::message::key(
                            "Could not move the damaged library aside",
                        )));
                    }
                    services
                        .service()
                        .with_closed_connections(|| {
                            crate::backup::set_aside_corrupt_library(services.ports())
                        })
                        .ok_or_else(|| {
                            crate::Error::unavailable(iptv_core::message::key(
                                "Could not move the damaged library aside",
                            ))
                        })?
                })
                .await
                .map_err(|_| {
                    crate::Error::unavailable(iptv_core::message::key(
                        "Could not move the damaged library aside",
                    ))
                })?
        }
    }

    /// Validates `backup_path`, sets the positively-corrupt library aside into
    /// `recovered/`, activates the restored snapshot, and reloads settings.
    /// The replacement guard stays with the worker if the UI drops its reply.
    pub async fn recover_corrupt_restore_backup(
        &self,
        backup_path: std::path::PathBuf,
        replacement_guard: impl Send + 'static,
    ) -> Result<std::path::PathBuf, crate::backup::RecoveryRestoreError> {
        use crate::backup::{RecoveryRestoreError, error::Error as BackupError};
        use iptv_core::message::key;
        // The store is replaced: the favorites read from it, and edits
        // queued for it, go with it, unwritten.
        crate::favorites::discard(self);
        let services = self.services();
        let worker = services.clone();
        let recovered = worker
            .spawn_blocking(move || {
                let _replacement_guard = replacement_guard;
                if !services.files().flush(std::time::Duration::from_secs(5)) {
                    return Err(RecoveryRestoreError::Backup(BackupError::from(key(
                        "Could not move the damaged library aside",
                    ))));
                }
                services
                    .service()
                    .with_closed_connections(|| {
                        crate::backup::restore_backup_file_into_empty_library(
                            services.ports(),
                            &backup_path,
                        )
                    })
                    .ok_or_else(|| {
                        RecoveryRestoreError::Backup(BackupError::from(key(
                            "Could not move the damaged library aside",
                        )))
                    })?
            })
            .await
            .map_err(|_| {
                RecoveryRestoreError::Backup(BackupError::from(key("The backup task stopped")))
            })??;
        let _ = crate::backup::take_resumed_settings_dirty(self.data_dir());
        self.load_settings();
        Ok(recovered)
    }

    /// Holds this owner's storage for the life of the process. Call before
    /// settings, restore activation or any storage worker starts.
    pub fn lock_storage(&self) -> Result<(), crate::backup::error::Error> {
        if !self.services().ports().file_storage {
            // One Worker owns a browser host's storage; there is no file to lock.
            return Ok(());
        }
        crate::backup::lock(self.data_dir())
    }

    /// The activation of a scheduled restore (or the recovery of an
    /// interrupted one), to run off the UI thread before anything under
    /// this owner's storage is opened.
    pub fn restore_activation(
        &self,
    ) -> impl FnOnce() -> Result<(), crate::backup::StartupError> + Send + 'static + use<> {
        let ports = self.services().ports().clone();
        move || {
            if !ports.file_storage {
                // No files, so no restore can be pending (backups need them).
                return Ok(());
            }
            if crate::backup::is_pending(&ports.directory)
                && !crate::recordings::host::stop_background_host(&ports.directory)
            {
                return Err(crate::backup::StartupError {
                    error: iptv_core::message::key(
                        "Recording host did not close; restart Patina before restoring",
                    )
                    .into(),
                    fatal: true,
                });
            }
            crate::recordings::host::activate_storage(&ports)
        }
    }

    /// Tells the user, once per owner, that settings last for the session:
    /// this host has neither a file writer nor a file host to save them.
    pub(crate) fn note_session_only(&self) {
        if !self.settings.session_only_noted().replace(true) {
            self.emit(crate::RuntimeEvent::Notify(
                "Changes are not saved on this device: they last until you show another playlist or close Patina.",
            ));
        }
    }

    /// The host has blocking workers: staged probes and backups need them,
    /// and natively imports, guide downloads and the file and favorites
    /// writers run on them. A cooperative browser host has none: its shell
    /// offers no probes or backups, and the others take their cooperative
    /// forms there.
    pub fn has_workers(&self) -> bool {
        self.services().has_workers()
    }

    /// This owner's network port (artwork makes its own client with its own
    /// limits, off the UI thread).
    pub fn network(&self) -> std::sync::Arc<dyn crate::network::Network> {
        self.services().ports().network.clone()
    }

    /// Runs `future` on this owner's network runtime (link resolves,
    /// artwork); await the handle for its output.
    #[cfg_attr(feature = "work-ledger", track_caller)]
    pub fn spawn_network<F>(&self, future: F) -> crate::execution::Join<F::Output>
    where
        F: Future + crate::MaybeSend + 'static,
        F::Output: crate::MaybeSend + 'static,
    {
        self.services().spawn(future)
    }

    /// The effective settings (defaults until [`Runtime::load_settings`]).
    pub fn settings(&self) -> std::sync::Arc<iptv_settings::Settings> {
        self.services().settings()
    }

    pub fn load_settings(&self) {
        crate::settings::load(self);
    }

    /// Checks the current settings authorization and storage state before
    /// starting an operation that will update this setting.
    pub fn check_setting_write(&self, key: &str) -> Result<(), crate::settings::SaveError> {
        crate::settings::check_setting_write(self, key)
    }

    pub fn set_setting(
        self: &Rc<Self>,
        key: &str,
        value: iptv_settings::Value,
    ) -> Result<(), crate::settings::SaveError> {
        crate::settings::set(self, key, value)
    }

    /// Saves a global setting and returns after publication or rollback.
    pub async fn set_setting_and_wait(
        self: &Rc<Self>,
        key: &str,
        value: iptv_settings::Value,
    ) -> Result<(), crate::settings::SaveError> {
        crate::settings::set_and_wait(self, key, value).await
    }

    /// Stores `value` for `key` as playlist `source`'s own setting.
    pub fn set_playlist_setting(
        self: &Rc<Self>,
        source: SourceId,
        key: &str,
        value: iptv_settings::Value,
    ) -> Result<(), crate::settings::SaveError> {
        let at = iptv_settings::Target::playlist(source.0.to_string());
        crate::settings::set_in(self, key, &at, value)
    }

    /// The streams at once `source`'s provider reported for its account
    /// (an Xtream account's `max_connections`), if an import of this
    /// session read it. A number in Settings' `playlists.max_connections`
    /// overrides it; Automatic takes it, else 2 (#482).
    pub fn reported_streams(&self, source: SourceId) -> Option<u32> {
        if self.catalog.shown_source() == Some(source)
            && let Some(limit) = self.catalog.account_streams()
        {
            return Some(limit);
        }
        if let Some(Some(limit)) = self.catalog.provider_limits().borrow().get(&source) {
            return Some(*limit);
        }
        if let Some(single) = self.catalog.single_schedule().borrow().as_ref()
            && single.source == source
            && single.limit.is_some()
        {
            return single.limit;
        }
        self.recorded_provider_limit(source)
    }

    /// Revalidates the group choice and the exact authority used for a handoff.
    pub async fn external_playback_allowed(
        &self,
        authority: ResolutionAuthority,
        group: String,
    ) -> Result<bool, crate::Error> {
        let access = self.parental_snapshot();
        Ok(self
            .services()
            .catalog()
            .playback_handoff(authority, Some(group), access)
            .await?
            .is_some())
    }

    /// Orders final admission behind queued parental changes. The returned
    /// policy revision also detects changes queued after this check.
    pub async fn authorize_external_playback(
        &self,
        authority: ResolutionAuthority,
        group: String,
    ) -> Result<Option<ExternalPlaybackAuthorization>, crate::Error> {
        let access = self.parental_snapshot();
        Ok(self
            .services()
            .catalog()
            .playback_handoff_ordered(authority, Some(group), access)
            .await?)
    }

    /// Checks source identity and parental policy in store order before a Cast load
    /// or opening the selected receiver's relay gate.
    pub async fn authorize_cast_playback(
        &self,
        authority: ResolutionAuthority,
    ) -> Result<Option<ExternalPlaybackAuthorization>, crate::Error> {
        let access = self.parental_snapshot();
        Ok(self
            .services()
            .catalog()
            .playback_handoff_ordered(authority, None, access)
            .await?)
    }

    /// Remembers `key` as the last channel of `source` (a zap never waits
    /// for the disk).
    pub fn save_last_channel(&self, source: Option<SourceId>, key: &str) {
        self.save_last_watched(source, key, None);
    }

    /// Queues the playlist's channel and optional group together.
    pub fn save_last_watched(&self, source: Option<SourceId>, key: &str, group: Option<&str>) {
        crate::playback::save_last_channel(&self.services(), source, key, group);
    }

    /// The last channel of `source`, a write still queued included.
    pub fn load_last_channel(&self, source: Option<SourceId>) -> Option<String> {
        self.load_last_watched(source).map(|last| last.channel)
    }

    /// Reads the playlist's channel and optional group, including a queued write.
    pub fn load_last_watched(&self, source: Option<SourceId>) -> Option<crate::model::LastWatched> {
        crate::playback::load_last_channel(&self.services(), source)
    }

    /// Playlist `source` was deleted: its last channel goes too.
    /// Remembers a live tune for the next start, in either mode. `key` and
    /// `group` are named as the guide on screen names them; `shown` is the
    /// playlist on screen, not used in All playlists (the key names its own).
    pub fn remember_last_watched(
        self: &std::rc::Rc<Self>,
        shown: Option<SourceId>,
        key: &str,
        group: Option<&str>,
    ) {
        use crate::data::combined;
        if !combined::active(self) {
            self.save_last_watched(shown, key, group);
            return;
        }
        // The playlist's own record too, in its own terms.
        if let Some((source, local)) = combined::owner(self, key) {
            let local_group = group
                .and_then(iptv_guide::combined::split_key)
                .filter(|(group_source, _)| *group_source == source.0)
                .map(|(_, group)| group);
            self.save_last_watched(Some(source), &local, local_group);
        }
        self.save_combined_last_watched(key, group);
    }

    pub fn forget_last_channel(&self, source: SourceId) {
        crate::playback::forget_source(&self.services(), source);
    }

    /// Remembers `key` as the last channel of the combined browser.
    pub fn save_combined_channel(&self, key: &str) {
        self.save_combined_last_watched(key, None);
    }

    /// Queues the combined browser's channel and optional group together.
    pub fn save_combined_last_watched(&self, key: &str, group: Option<&str>) {
        crate::playback::save_combined_channel(&self.services(), key, group);
    }

    /// The last channel of the combined browser, a queued write included.
    pub fn load_combined_channel(&self) -> Option<String> {
        crate::playback::load_combined_channel(&self.services()).map(|last| last.channel)
    }

    /// Keeps a picked playlist file in this owner's files (a picked
    /// document is only readable now; a refresh reads the copy). Returns its
    /// path.
    pub fn keep_picked_file(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> impl Future<Output = std::io::Result<String>> + use<> {
        let services = self.services();
        let (name, bytes) = (name.to_owned(), bytes.to_vec());
        async move { crate::imports::keep_picked_file(&services, &name, &bytes).await }
    }

    /// Makes the private copy of a playlist file picked at `origin` (see
    /// [`crate::file_host::documents`]) and answers its path, the playlist's
    /// location. Fails when this host cannot read picked files again.
    pub fn keep_playlist_origin(
        &self,
        origin: &str,
        name: &str,
    ) -> impl Future<Output = Result<String, crate::file_host::documents::DocumentError>> + use<>
    {
        let services = self.services();
        let (origin, name) = (origin.to_owned(), name.to_owned());
        async move { crate::picked_files::keep_origin(&services, &origin, &name).await }
    }

    pub fn reset_favorites(&self) {
        crate::favorites::reset(self);
    }

    pub fn sports_channel_favorite(&self, channel: &iptv_core::live::Identity) -> bool {
        crate::favorites::sports_favorite(self, channel)
    }

    pub fn favorite_channels(&self) -> Vec<usize> {
        crate::favorites::favorite_channels(self)
    }

    pub fn recent_channels(&self) -> Vec<usize> {
        crate::favorites::recent_channels(self)
    }

    pub fn favorites_channel_of(&self, key: &str) -> Option<usize> {
        crate::favorites::channel_of(self, key)
    }

    pub fn edit_favorites(self: &Rc<Self>, f: impl FnOnce(&mut std::collections::BTreeSet<usize>)) {
        crate::favorites::edit(self, f);
    }

    pub fn toggle_favorite(self: &Rc<Self>, channel: usize) {
        crate::favorites::toggle(self, channel);
    }

    /// Removes the favorite named by a key in the current guide and returns
    /// its stored position for a later Undo.
    pub fn remove_favorite(self: &Rc<Self>, key: &str) -> Option<crate::FavoriteRemoval> {
        crate::favorites::remove_for_undo(self, key)
    }

    /// Restores a removed favorite to its old position in the current order.
    pub fn undo_favorite_removal(self: &Rc<Self>, removal: crate::FavoriteRemoval) {
        crate::favorites::undo_removal(self, removal);
    }

    /// Clears persisted viewing history and invalidates the recent-channel list.
    pub fn clear_watch_history(&self) -> impl Future<Output = bool> + use<> {
        crate::favorites::clear_history(self)
    }

    /// Clears the recently watched channels on screen only (the shown
    /// playlists' live history), keeping watch time and on-demand progress.
    pub fn clear_recent_channels(&self) -> impl Future<Output = bool> + use<> {
        crate::favorites::clear_recent(self)
    }

    pub fn record_played(&self, key: &str) {
        crate::favorites::played(self, key);
    }

    /// Queues sampled live playback time against the original playlist and channel identity.
    pub fn add_channel_watch_time(&self, source: SourceId, key: String, elapsed_ms: u64) {
        crate::favorites::watch_time(self, source, key, elapsed_ms);
    }

    /// Applies new statistics on entering the guide or selecting a different list.
    pub fn refresh_watch_order(self: &Rc<Self>) {
        let dirty = std::mem::take(&mut *self.organization.watch_sort_dirty().borrow_mut());
        if dirty.is_empty() {
            return;
        }
        let owner = self.clone();
        self.spawn(async move {
            if !crate::favorites::flush(&owner).await {
                owner
                    .organization
                    .watch_sort_dirty()
                    .borrow_mut()
                    .extend(dirty);
                return;
            }
            let sources = owner
                .services()
                .call({
                    let dirty = dirty.clone();
                    move |store| {
                        let mut affected = Vec::new();
                        for source in dirty {
                            if store.has_watch_sort(source)? {
                                affected.push(source);
                            }
                        }
                        Ok(affected)
                    }
                })
                .await;
            match sources {
                Ok(sources) => {
                    for source in sources {
                        crate::data::watch_order_changed(&owner, source);
                    }
                }
                Err(_) => owner
                    .organization
                    .watch_sort_dirty()
                    .borrow_mut()
                    .extend(dirty),
            }
        });
    }

    /// How many favorites the guide's Favorites list shows.
    pub fn visible_favorite_count(&self) -> usize {
        crate::favorites::visible_count(self)
    }

    pub fn ordered_favorite_keys(&self) -> Vec<String> {
        crate::favorites::ordered_keys(self)
    }

    pub fn reorder_favorite(self: &Rc<Self>, key: &str, index: usize) {
        crate::favorites::reorder(self, key, index);
    }

    /// Restore provider order only for the playlist shown when requested.
    pub fn reset_favorite_order(
        self: &Rc<Self>,
        source: SourceId,
    ) -> impl Future<Output = Result<(), crate::Error>> + use<> {
        crate::favorites::reset_order(self, source)
    }

    /// Saves the order of a Favorites view (its channel keys): `playlist`'s,
    /// or All playlists' with `None`. Those favorites take, in this order,
    /// the places they hold now, and every other favorite keeps its own.
    /// Refused when that view is no longer on screen. Resolves once saved.
    pub async fn save_favorite_order(
        self: &Rc<Self>,
        playlist: Option<SourceId>,
        order: Vec<String>,
    ) -> Result<(), crate::Error> {
        let view = playlist.map_or(
            crate::favorites::FavoritesView::All,
            crate::favorites::FavoritesView::Playlist,
        );
        Ok(crate::favorites::save_order(self, view, order).await?)
    }

    /// Whether the notice for the missing favorites on screen was dismissed
    /// for the set as it is now.
    pub fn missing_favorites_dismissed(&self) -> bool {
        crate::favorites::missing_dismissed(self)
    }

    /// Hides the notice for the missing favorites on screen until that set
    /// changes.
    pub fn dismiss_missing_favorites(&self) {
        crate::favorites::dismiss_missing(self);
    }

    /// The Favorites view's order (channel keys) after saving `draft`:
    /// what a draft opened before the list changed shows.
    pub fn rebased_favorite_order(&self, draft: &[String]) -> Vec<String> {
        crate::favorites::rebased_order(self, draft)
    }

    /// The favorites of the view on screen missing from their playlists'
    /// latest updates: (playlist, channel id), in the favorites order.
    pub fn missing_favorites(&self) -> Vec<(SourceId, String)> {
        crate::favorites::missing(self)
    }

    /// Removes exactly these favorites (as the person confirmed). Resolves
    /// once saved; false when not (a notice says so).
    pub fn remove_missing_favorites(
        self: &Rc<Self>,
        keys: Vec<(SourceId, String)>,
    ) -> impl Future<Output = bool> + use<> {
        crate::favorites::remove_missing(self, keys)
    }

    /// Resolves once the favorite and history edits made so far are saved;
    /// false when they could not be.
    pub fn flush_favorites(self: &Rc<Self>) -> impl Future<Output = bool> + use<> {
        let owner = self.clone();
        async move { crate::favorites::flush(&owner).await }
    }

    pub fn flush_favorites_on_shutdown(&self) -> bool {
        crate::favorites::flush_on_shutdown(self)
    }

    pub fn shown_source(&self) -> Option<SourceId> {
        crate::stored::shown(self)
    }

    pub fn shown_sources(&self) -> Vec<SourceId> {
        crate::stored::shown_sources(self)
    }

    pub fn guide_status(&self) -> crate::stored::GuideStatus {
        crate::stored::guide_status(self)
    }

    pub fn is_updating(&self, source: SourceId) -> bool {
        crate::stored::updating(self, source)
    }

    pub fn source_lines(&self, source: SourceId) -> Vec<iptv_library::SourceLine> {
        crate::stored::source_lines(self, source)
    }

    pub fn reusable_guide_sources(
        &self,
        source: SourceId,
    ) -> Vec<iptv_library::ReusableGuideSource> {
        crate::stored::reusable_guide_sources(self, source)
    }

    pub fn cached_guide_state(&self, source: SourceId) -> Option<iptv_library::GuideSnapshot> {
        crate::stored::cached_guide_state(self, source)
    }

    pub fn playlists(&self) -> Result<Vec<iptv_library::Playlist>, crate::Error> {
        crate::library::playlists(self)
    }

    /// Stored playlist `id` with its details (secrets included: for the
    /// details form only, never shown or logged).
    pub fn source_details(&self, id: SourceId) -> Option<iptv_providers::model::Source> {
        crate::library::source_details(self, id)
    }

    /// Identity of the current stored source for a delayed playlist edit.
    pub fn playlist_incarnation(&self, id: SourceId) -> Option<String> {
        self.catalog.library_snapshot().with(|snapshot| {
            snapshot
                .borrow()
                .as_ref()?
                .details
                .get(&id)
                .map(|s| s.incarnation.clone())
        })
    }

    pub fn is_browsing_all(&self) -> bool {
        self.catalog.combined()
    }
}

#[cfg(feature = "test-support")]
impl Runtime {
    /// Captures completion of the current synthetic import before it is revoked.
    pub fn pending_import_completion(
        &self,
        source: SourceId,
    ) -> Option<impl Future<Output = ()> + use<>> {
        crate::library::pending_import(self, source).map(|job| async move {
            job.until_finished().await;
        })
    }

    /// Occupies the store writer for `duration` after the work queued
    /// before it.
    pub fn occupy_writer(&self, duration: std::time::Duration) {
        self.services().occupy_writer(duration);
    }

    /// Holds the actual analysis lane behind a test-owned release barrier.
    /// Entry acknowledgement makes contention tests independent of scheduling.
    /// Dropping the release sender, or the watchdog, always releases the lane.
    pub fn hold_analysis(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        self.services().hold_analysis()
    }

    /// Pauses the next inspection after SQLite has actually executed scan work.
    /// The bounded test barrier never changes a production build's behavior.
    pub fn hold_inspection_scan(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered, observed) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        self.inspection.set_scan_hook(Box::new(move || {
            let _ = entered.send(());
            let _ = resume.recv_timeout(std::time::Duration::from_secs(10));
        }));
        (observed, release)
    }

    /// A stored source's catalog size as an import worker reads it (a
    /// blocking read on the reader lane), to run on another thread.
    pub fn worker_catalog_size(
        &self,
        source: SourceId,
    ) -> impl FnOnce() -> Result<(usize, usize), crate::Error> + Send + 'static + use<> {
        let services = self.services();
        move || {
            let (groups, channels) = crate::stored::catalog(&services, source)?;
            Ok((groups.len(), channels.len()))
        }
    }

    /// Reads a display snapshot without exposing its native metadata records.
    /// The read-lane contention test warms the reader before occupying the writer.
    pub async fn read_library_metadata(&self) -> Result<(), crate::Error> {
        crate::library::snapshot(self)
            .await
            .map(|_| ())
            .map_err(Into::into)
    }
}
