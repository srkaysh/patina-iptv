//! Shared routes into library screens and the runtime's parental gate.

use iptv_core::parental::Target;
use iptv_runtime::model::SourceId;
use nsh_core::prelude::Owner;

use crate::root::parental::protected_settings;
pub(crate) use crate::root::parental::{request, request_if};

/// Runs `then` now, or after the PIN while the settings are protected and locked.
pub(crate) fn settings_guarded(owner: Owner, then: impl FnOnce() + 'static) {
    if crate::wiring::settings::choice(iptv_settings::keys::PARENTAL_REQUIRE_PIN_FOR)
        == "blocked_content_and_settings"
        && !crate::wiring::runtime_owner::runtime().parental_settings_allowed()
    {
        protected_settings(owner, then);
    } else {
        then();
    }
}

// Guide settings opens the shown playlist's editors, or the playlist
// picker when no source is currently selected.
pub(crate) fn guide_sources(ui: nsh_core::prelude::Owner, playlist: Option<SourceId>) {
    if let Some(playlist) = playlist {
        crate::root::epg_sources::open(ui, playlist);
    } else {
        crate::root::playlists::open(ui);
    }
}

pub(crate) fn add_playlist(ui: nsh_core::prelude::Owner) {
    if crate::wiring::runtime_owner::runtime().parental_has_pin()
        && !crate::wiring::runtime_owner::runtime().parental_settings_allowed()
    {
        request(ui, Target::settings(), move || {
            crate::root::wizard::open_add(ui)
        });
    } else {
        crate::root::wizard::open_add(ui);
    }
}

/// Opens the playlist manager above the Settings screen.
pub(crate) fn manage_playlists(owner: Owner) {
    crate::root::playlists::choose_for_management(owner);
}

pub(crate) fn reorder_playlists(ui: nsh_core::prelude::Owner) {
    crate::root::organization::open_playlist_reorder(ui, None);
}

// Shell dispatch entry points exposed to feature trees without naming `shell/`.
pub(crate) use crate::root::chooser::{
    close as close_chooser, open as open_chooser, open_remove_missing,
};
pub(crate) use crate::shell::app::guide_layer;
pub(crate) use crate::shell::app::{guide_chrome_pointer_events, pointer_moved, toggle_panels};
pub(crate) use crate::shell::back::ask_before_leaving;
pub(crate) use crate::shell::chooser::layer as chooser_layer;
pub(crate) use iptv_presentation::chooser::Kind as ChooserKind;

/// Stable source-scoped identity; on-demand content uses the global size.
pub(crate) fn picture_identity(owner: Owner, surface: usize) -> Option<String> {
    if surface == 0 && crate::playback::on_demand::active(owner) {
        return None;
    }
    let key = crate::root::player::player(owner)
        .stream(surface)
        .key
        .get()?;
    let schedule = crate::wiring::runtime_owner::schedule();
    let channel = schedule.find_channel(&key)?;
    let identity =
        crate::wiring::runtime_owner::runtime().search_channel_identity(&*schedule, channel)?;
    Some(serde_json::json!([identity.source, identity.incarnation(), identity.content]).to_string())
}

/// The current picture size's name (the control row shows it).
pub(crate) fn picture_name(owner: Owner) -> &'static str {
    let ch =
        crate::root::player::surface(owner).and_then(|surface| picture_identity(owner, surface));
    crate::kit::i18n::picture_label(crate::root::shared::picture_for_channel(
        owner,
        ch.as_deref(),
    ))
}
#[cfg(feature = "test-support")]
pub(crate) use crate::root::menu::perform as perform_menu;
pub(crate) use crate::root::menu::{
    close as close_menu, empty_group_settings_available, has_group_options,
    offer_external_player_reset, open as open_menu, open_at as open_menu_at,
    open_channel as open_channel_menu, open_empty_group_settings, open_group_options,
    open_playlist_options, open_playlist_order, open_timeline_context,
};
pub(crate) use crate::shell::desktop::{
    close_after_shutdown, focus_main, keep_reachable as keep_window_reachable, main_hidden,
    pointer_entered, pointer_forget, show_main, with_window,
};
pub(crate) use crate::shell::input::{
    bind as bind_input, context as input_context, window as input_window,
};
pub(crate) use crate::shell::keymap::media_toggle_override;
pub(crate) use crate::shell::menu_view::{layer as menu_layer, playlist_layer};
pub(crate) use crate::shell::overlays::{any_overlay_open, overlay_open, top_overlay};
pub(crate) use crate::shell::startup_view::set_restore_available;
