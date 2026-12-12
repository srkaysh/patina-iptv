//! Live [`PlaylistsPort`] implementation backed by `iptv_runtime`.

use std::rc::Rc;

use iptv_library::{Playlist, SourceId};
use iptv_presentation::library::playlists::PolicyEdit;
use iptv_providers::model::Source;
use iptv_runtime::Runtime;
use iptv_runtime::data;

use crate::kit::i18n::{tr, trf};
use crate::kit::playlists_words::PlaylistActivity;
use crate::stores::playlists::{PlaylistSaveError, PlaylistsPort};
use crate::stores::ports::BoxFuture;

pub(crate) fn map_activity(activity: &iptv_runtime::model::Activity) -> PlaylistActivity {
    match activity {
        iptv_runtime::model::Activity::Running(p) => PlaylistActivity::Running(*p),
        iptv_runtime::model::Activity::Checking(p) => PlaylistActivity::Checking(*p),
        iptv_runtime::model::Activity::Rejected(f) => PlaylistActivity::Rejected(*f),
        iptv_runtime::model::Activity::Done(Ok(_)) => PlaylistActivity::Succeeded,
        iptv_runtime::model::Activity::Done(Err(f)) => PlaylistActivity::Failed(*f),
    }
}

pub(crate) struct LivePlaylistsPort {
    runtime: Rc<Runtime>,
}

impl LivePlaylistsPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl PlaylistsPort for LivePlaylistsPort {
    fn load(&self) -> Vec<Playlist> {
        self.runtime.playlists().unwrap_or_else(|e| {
            log::warn!("iptv playlists: the store is unavailable: {e}");
            Vec::new()
        })
    }

    fn is_current(&self, id: SourceId, incarnation: &str) -> bool {
        self.runtime.playlist_incarnation(id).as_deref() == Some(incarnation)
    }

    fn now_unix(&self) -> i64 {
        crate::time::wall_unix()
    }

    fn local_offset_minutes(&self, unix: i64) -> i32 {
        crate::host::offset_minutes(unix)
    }

    fn playlist_files_available(&self) -> bool {
        crate::host::playlist_files::available()
    }

    fn parental_settings_blocked(&self) -> bool {
        self.runtime.parental_has_pin() && !self.runtime.parental_settings_allowed()
    }

    fn on_demand_enabled(&self, id: SourceId) -> bool {
        self.runtime.settings().bool(
            iptv_settings::keys::PLAYLISTS_INCLUDE_VOD,
            &iptv_settings::Target::playlist(id.0.to_string()),
        )
    }

    fn playlist_sort_label(&self) -> String {
        let order = self.runtime.settings().choice(
            iptv_settings::keys::PLAYLIST_SORT,
            &iptv_settings::Target::Global,
        );
        match order {
            "manual" => tr("Custom order"),
            "name" => tr("By name"),
            "added" => tr("By date added"),
            "playlist_order" => tr("As in the playlist"),
            "watch_time" => tr("Most watched first"),
            "date_added" => tr("Newest first"),
            "rating" => tr("Best rated first"),
            "year" => tr("By year"),
            "last_modified" => tr("Recently changed first"),
            _ => order,
        }
        .to_owned()
    }

    fn next_playlist_after_deletion(&self, id: SourceId) -> Option<String> {
        data::next_playlist_after_deletion(&self.runtime, id)
    }

    fn switch_all(&self) {
        data::switch_all(&self.runtime);
    }

    fn switch_to(&self, id: SourceId) {
        data::switch_to(&self.runtime, id);
    }

    fn refresh(&self, id: SourceId) {
        data::refresh(&self.runtime, id);
    }

    fn refresh_all(&self) {
        data::refresh_all(&self.runtime);
    }

    fn choose_file(&self, id: SourceId) -> BoxFuture<()> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            let Some(incarnation) = runtime.playlist_incarnation(id) else {
                return;
            };
            let Some(mut source) = runtime.source_details(id) else {
                return;
            };
            let iptv_providers::model::SourceConfig::M3u(config) = &mut source.config else {
                return;
            };
            let Some(chosen) = crate::host::playlist_files::choose(&runtime).await else {
                return;
            };
            config.location = iptv_providers::SecretUrl::new(chosen.path);
            config.origin = chosen.origin.map(iptv_providers::SecretUrl::new);
            data::try_details_if_current(&runtime, id, &incarnation, source);
        })
    }

    fn update_policy(
        &self,
        id: SourceId,
        edit: PolicyEdit,
    ) -> BoxFuture<Result<(), PlaylistSaveError>> {
        if edit == PolicyEdit::Hide {
            let saved = data::hide_playlist(&self.runtime, id);
            return Box::pin(async move {
                saved.await.map(|_| ()).map_err(|error| match error {
                    data::PlaylistVisibilityError::SettingsLocked => {
                        PlaylistSaveError::ParentalLocked
                    }
                    data::PlaylistVisibilityError::SaveFailed => PlaylistSaveError::Other,
                })
            });
        }
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            data::update_policy(&runtime, id, move |p| edit.apply(p))
                .await
                .map_err(|e| {
                    if e.settings_locked() {
                        PlaylistSaveError::ParentalLocked
                    } else {
                        PlaylistSaveError::Other
                    }
                })
        })
    }

    fn toggle_on_demand(&self, id: SourceId) {
        let on = self.on_demand_enabled(id);
        if let Err(error) = self.runtime.set_playlist_setting(
            id,
            iptv_settings::keys::PLAYLISTS_INCLUDE_VOD.as_str(),
            iptv_settings::Value::Bool(!on),
        ) {
            match error {
                iptv_runtime::model::SaveError::ParentalLocked => {
                    crate::kit::toast::notify(tr(
                        "Unlock parental controls before changing settings",
                    ));
                }
                iptv_runtime::model::SaveError::Storage(_) => {
                    crate::kit::toast::notify(tr(
                        "Settings could not be saved. Check storage permissions and try again.",
                    ));
                }
                iptv_runtime::model::SaveError::Durability(_) => {
                    crate::kit::toast::notify(tr(
                        "Settings updated, but we could not confirm they were saved safely. Check storage and try again.",
                    ));
                }
                iptv_runtime::model::SaveError::Invalid(_) => {
                    crate::kit::toast::notify(&error.to_string());
                }
            }
        }
    }

    fn rename(&self, id: SourceId, name: String) -> BoxFuture<Result<(), PlaylistSaveError>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            data::rename(&runtime, id, &name).await.map_err(|e| {
                if e.settings_locked() {
                    PlaylistSaveError::ParentalLocked
                } else {
                    PlaylistSaveError::Other
                }
            })
        })
    }

    fn delete(&self, id: SourceId) -> BoxFuture<Result<(), PlaylistSaveError>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            data::delete(&runtime, id).await.map_err(|e| {
                if e.settings_locked() {
                    PlaylistSaveError::ParentalLocked
                } else {
                    PlaylistSaveError::Other
                }
            })
        })
    }

    fn source_details(&self, id: SourceId) -> Option<Source> {
        self.runtime.source_details(id)
    }

    fn try_details(&self, id: SourceId, source: Source) {
        data::try_details(&self.runtime, id, source);
    }

    fn set_user_agent(&self, id: SourceId, agent: Option<String>) {
        data::set_user_agent(&self.runtime, id, agent);
    }

    fn group_order_label(&self, id: SourceId) -> String {
        use iptv_core::organization::Sort;
        let schedule = self.runtime.schedule();
        let list = iptv_presentation::lists::ListId::Group(format!("playlist:{}", id.0));
        let order = match list
            .resolve(&*schedule)
            .map(iptv_presentation::lists::Entry::at)
        {
            Some(iptv_presentation::lists::Entry::Group(group)) => schedule.groups_order(group),
            _ => Default::default(),
        };
        let method = match order {
            Sort::Provider => tr("Playlist order"),
            Sort::Name => tr("Name (A–Z)"),
            Sort::NameDescending => tr("Name (Z–A)"),
            Sort::LastWatched => tr("Last watched (newest first)"),
            Sort::OldestWatched => tr("Last watched (oldest first)"),
            Sort::MostWatched => tr("Watch time (most first)"),
            Sort::LeastWatched => tr("Watch time (least first)"),
            Sort::Manual => tr("Custom order"),
        };
        trf("Group order: {method}", &[("method", method.into())])
    }

    fn notify_save_error(&self, error: PlaylistSaveError, changes_library: bool) {
        match error {
            PlaylistSaveError::ParentalLocked => {
                crate::kit::toast::notify(tr("Unlock parental controls before changing settings"));
            }
            PlaylistSaveError::Other if changes_library => {
                crate::kit::toast::notify(tr(
                    "The change could not be saved. Reopen the list and try again.",
                ));
            }
            PlaylistSaveError::Other => {}
        }
    }
}
