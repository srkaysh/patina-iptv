//! Live shell port for `MenuStore`.

use std::rc::Rc;

use iptv_core::guide::{Program, Schedule};
use iptv_core::organization::GroupPreference;
use iptv_library::OrganizationScope as Kind;
use iptv_runtime::Runtime;
use iptv_runtime::data::{self as rt_data, Playlist};
use iptv_runtime::model::SourceId;
use iptv_settings::{Target, keys};

use crate::stores::menu::MenuPort;
use crate::stores::ports::BoxFuture;

/// Live implementation of [`MenuPort`] backed by an explicit [`Runtime`].
pub(crate) struct LiveMenuPort {
    runtime: Rc<Runtime>,
}

impl LiveMenuPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl MenuPort for LiveMenuPort {
    fn schedule(&self) -> Rc<dyn Schedule> {
        self.runtime.schedule()
    }

    fn playlists(&self) -> Vec<Playlist> {
        rt_data::playlist_visibility_rows(&self.runtime)
    }

    fn combined_active(&self) -> bool {
        rt_data::combined::active(&self.runtime)
    }

    fn combined_owner(&self, key: &str) -> Option<(SourceId, String)> {
        rt_data::combined::owner(&self.runtime, key)
    }

    fn visible_favorite_count(&self) -> usize {
        self.runtime.visible_favorite_count()
    }

    fn missing_favorites_empty(&self) -> bool {
        self.runtime.missing_favorites().is_empty()
    }

    fn playlists_by_hand(&self) -> bool {
        self.runtime
            .settings()
            .choice(keys::PLAYLIST_SORT, &Target::Global)
            == "manual"
    }

    fn playlist_sort_choice(&self) -> &'static str {
        self.runtime
            .settings()
            .choice(keys::PLAYLIST_SORT, &Target::Global)
    }

    fn player_popups_supported(&self) -> bool {
        crate::host::PLAYER_POPUPS
    }

    fn external_player_supported(&self) -> bool {
        crate::host::EXTERNAL_PLAYER
    }

    fn external_player_available(&self) -> bool {
        crate::host::external_player_available()
    }

    fn toggle_favorite(&self, channel: usize) {
        self.runtime.toggle_favorite(channel);
    }

    fn hide_channel(&self, source: SourceId, id: String) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::hide_channel(&self.runtime, source, id);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn hide_group(&self, source: SourceId, id: String) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::hide_group(&self.runtime, source, id);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn set_group_preference(
        &self,
        source: SourceId,
        id: String,
        preference: GroupPreference,
    ) -> BoxFuture<Result<(), ()>> {
        let fut =
            iptv_runtime::commands::set_group_preference(&self.runtime, source, id, preference);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn reset_group_name(
        &self,
        source: SourceId,
        incarnation: String,
        id: String,
    ) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::rename_organization_item(
            &self.runtime,
            source,
            Kind::Groups,
            id,
            String::new(),
            incarnation,
        );
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn reset_channel_name(
        &self,
        source: SourceId,
        incarnation: String,
        id: String,
    ) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::rename_channel(
            &self.runtime,
            source,
            incarnation,
            id,
            String::new(),
        );
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn organization_changed(&self, source: SourceId) {
        rt_data::organization_changed(&self.runtime, source);
    }

    fn listing_text(&self, schedule: &dyn Schedule, channel: usize, program: Program) -> String {
        iptv_presentation::listings::listing_text(
            schedule.listing(channel, program),
            crate::kit::i18n::language(),
        )
    }

    fn save_playlist_sort(
        &self,
        value: &'static str,
    ) -> Result<(), iptv_runtime::model::SaveError> {
        self.runtime.set_setting(
            keys::PLAYLIST_SORT.as_str(),
            iptv_settings::Value::Enum(value.to_owned()),
        )
    }

    fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>> {
        let saved = rt_data::toggle_playlist_visibility(&self.runtime, id);
        Box::pin(async move {
            saved
                .await
                .map(|_| ())
                .map_err(|error| error == rt_data::PlaylistVisibilityError::SettingsLocked)
        })
    }

    fn notify_raw(&self, message: &str) {
        crate::kit::toast::notify(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_by_hand_tracks_manual_name_and_added_choices_and_keeps_choice_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Rc::new(Runtime::new(iptv_runtime::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x41; 32])),
        )));
        let port = LiveMenuPort::new(Rc::clone(&runtime));

        assert!(port.playlists_by_hand());
        assert_eq!(port.playlist_sort_choice(), "manual");

        for (choice, expected_manual) in [("name", false), ("added", false), ("manual", true)] {
            port.save_playlist_sort(choice).unwrap();
            assert_eq!(port.playlists_by_hand(), expected_manual);
            assert_eq!(port.playlist_sort_choice(), choice);
        }
    }
}
