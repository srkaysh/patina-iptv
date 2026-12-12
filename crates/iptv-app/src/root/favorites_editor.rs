//! Root wiring for [`FavoritesEditorStore`].

use std::rc::Rc;

use iptv_runtime::Runtime;

use crate::shell::ports::favorites_editor::LiveFavoritesEditorPort;
use crate::stores::favorites_editor::{FavoritesEditorHooks, FavoritesEditorStore};
use crate::stores::window::WindowSet;

/// Creates the main-window [`FavoritesEditorStore`] with its live port and hooks.
pub(crate) fn build_favorites_editor_store(
    ui: nsh_core::prelude::Owner,
    rt: Rc<Runtime>,
) -> FavoritesEditorStore {
    let hooks = FavoritesEditorHooks {
        current_guide_list: Rc::new(move || crate::root::guide::list_rc_untracked(ui)),
        with_favorites: Rc::new(move |f| crate::root::shared::with_favorites(ui, f)),
        history_scores_hidden: Rc::new(move || {
            crate::root::sports_watch::history_scores_hidden(ui)
        }),
    };
    FavoritesEditorStore::new(LiveFavoritesEditorPort::new(rt), hooks)
}

/// Closes the favorites editor when the underlying catalog changes.
pub(crate) fn close(ui: nsh_core::prelude::Owner) {
    if let Some(store) = ui.run(WindowSet::lookup).main(|main| main.favorites_editor) {
        store.close();
    }
}
