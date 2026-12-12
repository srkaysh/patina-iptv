//! Shell entry points for favorite actions; state and persistence live in Runtime.

pub fn toggle(_ui: nsh_core::prelude::Owner, channel: usize) {
    crate::wiring::runtime_owner::runtime().toggle_favorite(channel);
}
/// Removes the guide row's favorite and offers to restore its saved place.
pub(crate) fn remove_with_undo(surface: usize, key: &str) {
    use crate::kit::{i18n::tr, toast};

    let runtime = crate::wiring::runtime_owner::runtime();
    if let Some(removal) = runtime.remove_favorite(key) {
        toast::notify_action_on(
            surface,
            tr("Removed from favorites"),
            tr("Undo"),
            move || {
                runtime.undo_favorite_removal(removal);
            },
        );
    }
}
pub fn reorder(_ui: nsh_core::prelude::Owner, key: &str, index: usize) {
    crate::wiring::runtime_owner::runtime().reorder_favorite(key, index);
}
/// A new app root must reload persisted favorites, including an applied restore.
pub fn reset() {
    crate::wiring::runtime_owner::runtime().reset_favorites();
}
/// The favorites on screen as catalog channels, in their order.
pub fn favorite_channels() -> Vec<usize> {
    crate::wiring::runtime_owner::runtime().favorite_channels()
}
/// The recently watched channels on screen, newest first.
pub fn recent_channels() -> Vec<usize> {
    crate::wiring::runtime_owner::runtime().recent_channels()
}
/// Empties the recently watched channels on screen, as a TV's strip
/// Clear does (#770): the shown playlists' live history only. Watch time,
/// other playlists' history, on-demand progress and this session's
/// previous channel stay. Behind the parental PIN when it guards settings,
/// as Settings' Clear watch history; a failed save says so.
pub fn clear_recent(ui: nsh_core::prelude::Owner) {
    crate::wiring::navigation::settings_guarded(ui, || {
        let runtime = crate::wiring::runtime_owner::runtime();
        let saved = runtime.clear_recent_channels();
        crate::wiring::tasks::spawn_in_app(async move {
            if saved.await {
                runtime.refresh_watch_order();
            } else {
                crate::kit::toast::notify(crate::kit::i18n::tr(
                    "Recent channel changes could not be saved; try again",
                ));
            }
        });
    });
}
/// A live channel started playing (by key).
pub fn played(key: &str) {
    crate::wiring::runtime_owner::runtime().record_played(key);
}
/// Ordered keys of the displayed source.
/// Root teardown only: queued edits outlive their UI owner and drain first.
pub fn flush_on_shutdown() -> bool {
    crate::wiring::runtime_owner::runtime().flush_favorites_on_shutdown()
}
/// The favorites of the view on screen missing from their playlists' latest
/// updates: (playlist, channel id), in the favorites order.
pub fn missing() -> Vec<(iptv_runtime::model::SourceId, String)> {
    crate::wiring::runtime_owner::runtime().missing_favorites()
}
