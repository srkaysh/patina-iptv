use std::{cell::RefCell, rc::Rc};

use iptv_core::{
    guide::{Program, Schedule},
    organization::GroupPreference,
};
use iptv_guide::EpgSchedule;
use iptv_library::{Playlist, SourceId};
use iptv_presentation::lists::ALL;
use iptv_runtime::model::SaveError;

use crate::stores::{
    menu::{MenuHooks, MenuPort},
    ports::BoxFuture,
};

/// Two windows can read and write the same in-memory playlist policies.
#[derive(Clone, Default)]
pub(crate) struct FakeMenuPort {
    playlists: Rc<RefCell<Vec<Playlist>>>,
}

impl FakeMenuPort {
    #[cfg(test)]
    pub(super) fn replace_playlists(&self, rows: Vec<Playlist>) {
        self.playlists.replace(rows);
    }

    #[cfg(test)]
    pub(crate) fn new(playlists: Vec<Playlist>) -> Self {
        Self {
            playlists: Rc::new(RefCell::new(playlists)),
        }
    }
}

impl MenuPort for FakeMenuPort {
    fn schedule(&self) -> Rc<dyn Schedule> {
        Rc::new(EpgSchedule::new(Vec::new(), Default::default(), 0))
    }

    fn playlists(&self) -> Vec<Playlist> {
        self.playlists.borrow().clone()
    }

    fn combined_active(&self) -> bool {
        !self.playlists.borrow().is_empty()
    }

    fn combined_owner(&self, _key: &str) -> Option<(SourceId, String)> {
        None
    }

    fn visible_favorite_count(&self) -> usize {
        0
    }

    fn missing_favorites_empty(&self) -> bool {
        true
    }

    fn playlists_by_hand(&self) -> bool {
        false
    }

    fn playlist_sort_choice(&self) -> &'static str {
        "added"
    }

    fn player_popups_supported(&self) -> bool {
        false
    }

    fn external_player_supported(&self) -> bool {
        false
    }

    fn external_player_available(&self) -> bool {
        false
    }

    fn toggle_favorite(&self, _channel: usize) {}

    fn hide_channel(&self, _source: SourceId, _id: String) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Err(()) })
    }

    fn hide_group(&self, _source: SourceId, _id: String) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Err(()) })
    }

    fn set_group_preference(
        &self,
        _source: SourceId,
        _id: String,
        _preference: GroupPreference,
    ) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Err(()) })
    }

    fn reset_group_name(
        &self,
        _source: SourceId,
        _incarnation: String,
        _id: String,
    ) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Err(()) })
    }

    fn reset_channel_name(
        &self,
        _source: SourceId,
        _incarnation: String,
        _id: String,
    ) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Err(()) })
    }

    fn organization_changed(&self, _source: SourceId) {}

    fn listing_text(&self, _schedule: &dyn Schedule, _channel: usize, _program: Program) -> String {
        String::new()
    }

    fn save_playlist_sort(&self, _value: &'static str) -> Result<(), SaveError> {
        panic!("this fake only writes playlist visibility")
    }

    fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>> {
        let playlists = Rc::clone(&self.playlists);
        Box::pin(async move {
            let mut playlists = playlists.borrow_mut();
            let playlist = playlists
                .iter_mut()
                .find(|playlist| playlist.id == id)
                .ok_or(false)?;
            playlist.policy.enabled = !playlist.policy.enabled;
            Ok(())
        })
    }

    fn notify_raw(&self, message: &str) {
        panic!("unexpected menu error: {message}");
    }
}

/// Defaults for a menu attached to the all-playlists guide.
pub(crate) fn hooks() -> MenuHooks {
    MenuHooks {
        clock_text: Rc::new(|_| String::new()),
        guide_context: Rc::new(|| (0, 0, ALL, false, None)),
        guide_tap: Rc::new(|_, _| {}),
        guide_contains_channel: Rc::new(|_| false),
        now_minute: Rc::new(|| 0),
        program_description: Rc::new(|_, _, _| None),
        guide_offset: Rc::new(|_, _| 0),
        allow_guide_channel: Rc::new(|_| true),
        missing_favorites_banner: Rc::new(|| false),
        missing_favorites_confirm: Rc::new(|| {}),
        missing_favorites_dismiss: Rc::new(|| {}),
        playback_context: Rc::new(|| (false, None)),
        hold_browse_playback: Rc::new(|| {}),
        can_open_player_window: Rc::new(|_| false),
        open_player_window: Rc::new(|_| {}),
        select_archive: Rc::new(|_, _, _, _| {}),
        live_target: Rc::new(|_| None),
        stored_channel: Rc::new(|_| None),
        shown_source: Rc::new(|| None),
        is_favorite: Rc::new(|_| false),
        recording_channel_action: Rc::new(|_| None),
        recording_details_can_record: Rc::new(|_, _| false),
        recording_action: Rc::new(|_| false),
        parental_block: Rc::new(|_| {}),
        parental_manage: Rc::new(|| {}),
        settings_guarded: Rc::new(|run| run()),
        open_settings: Rc::new(|| {}),
        open_playlist_guide_actions: Rc::new(|_| {}),
        open_search: Rc::new(|| {}),
        open_favorites_editor: Rc::new(|_, _| {}),
        open_guide_assign: Rc::new(|_| {}),
        open_custom_group_create: Rc::new(|_| {}),
        open_custom_group_copy: Rc::new(|_, _| {}),
        organization_action: Rc::new(|_| {}),
        sports_rows: Rc::new(|_| None),
        sports_choose: Rc::new(|_, _| iptv_presentation::sports::PanelOutcome::Close),
        sports_closed: Rc::new(|| {}),
    }
}
