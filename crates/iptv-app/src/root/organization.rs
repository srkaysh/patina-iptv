//! Cross-feature root operations for channel, group, and playlist organization.

use std::collections::HashMap;
use std::rc::Rc;

use iptv_core::organization::BlockKind;
use iptv_library::{OrganizationScope as Kind, SourceId};
use iptv_presentation::lists::ListId;
use iptv_presentation::organization::{Mode, Placement, Scope};
use nsh_core::prelude::Owner;

use crate::kit::reorder_drag::DragCallbacks;
use crate::stores::organization::{OrganizationStore, is_contents_hidden};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<OrganizationStore> {
    owner.run(WindowSet::lookup).organization()
}

pub(crate) fn open(owner: Owner, source: SourceId, kind: Kind, focus: Option<String>) {
    if let Some(s) = store(owner) {
        s.open(source, kind, focus);
    }
}

pub(crate) fn open_mode(
    owner: Owner,
    source: SourceId,
    kind: Kind,
    focus: Option<String>,
    mode: Mode,
) {
    if let Some(s) = store(owner) {
        s.open_mode(source, kind, focus, mode);
    }
}

pub(crate) fn rename_group(owner: Owner, source: SourceId, incarnation: String, id: String) {
    if let Some(s) = store(owner) {
        s.rename_group(source, incarnation, id);
    }
}

pub(crate) fn rename_channel(owner: Owner, channel: iptv_search::ChannelId, name: String) {
    if let Some(s) = store(owner) {
        s.rename_channel(channel, name);
    }
}

pub(crate) fn open_playlist_reorder(owner: Owner, preferred: Option<SourceId>) {
    if let Some(s) = store(owner) {
        s.open_playlist_reorder(preferred);
    }
}

pub(crate) fn open_group_reorder(
    owner: Owner,
    source: SourceId,
    focus: Option<String>,
    list: ListId,
) {
    if let Some(s) = store(owner) {
        s.open_group_reorder(source, focus, list);
    }
}

pub(crate) fn open_context_reorder(
    owner: Owner,
    scope: Scope,
    focus: Option<String>,
    list: ListId,
) {
    if let Some(s) = store(owner) {
        s.open_context_reorder(scope, focus, list);
    }
}

pub(crate) fn open_sort(owner: Owner, source: SourceId, kind: Kind, list: Option<ListId>) {
    if let Some(s) = store(owner) {
        s.open_sort(source, kind, list);
    }
}

pub(crate) fn set_block(
    owner: Owner,
    source: SourceId,
    kind: BlockKind,
    id: String,
    blocked: bool,
) {
    if let Some(s) = store(owner) {
        s.set_block(source, kind, id, blocked);
    }
}

pub(crate) fn is_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_open())
}

pub(crate) fn guide_order_open(owner: Owner) -> bool {
    store(owner)
        .and_then(|s| s.read_screen(|o| matches!(o.placement, Placement::Guide { .. })))
        .unwrap_or(false)
}

pub(crate) fn group_column_order_open(owner: Owner) -> bool {
    store(owner)
        .and_then(|s| s.read_screen(|o| o.placement == Placement::Groups))
        .unwrap_or(false)
}

pub(crate) fn inline_order_open(owner: Owner) -> bool {
    store(owner)
        .and_then(|s| {
            s.read_screen(|o| matches!(o.placement, Placement::Groups | Placement::Guide { .. }))
        })
        .unwrap_or(false)
}

pub(crate) fn guide_order_accessible(ui: nsh_core::prelude::Owner) -> bool {
    store(ui)
        .and_then(|s| {
            s.read_screen(|o| {
                matches!(o.placement, Placement::Guide { .. })
                    && crate::wiring::navigation::top_overlay(ui)
                        == Some(crate::kit::overlay::Overlay::Organization)
                    && !is_contents_hidden(o)
            })
        })
        .unwrap_or(false)
}

pub(crate) fn guide_order_focus(owner: Owner) -> Option<(usize, bool)> {
    store(owner)?.read_screen(|s| {
        if !matches!(s.placement, Placement::Guide { .. }) {
            return None;
        }
        let order = s.editor.reorder.as_ref()?;
        Some((order.focus_index()?, order.selected().is_some()))
    })?
}

pub(crate) fn guide_order_scope(owner: Owner) -> Option<(Scope, ListId)> {
    store(owner)?.read_screen(|s| {
        let Placement::Guide { list, .. } = &s.placement else {
            return None;
        };
        Some((s.scope.clone()?, list.clone()))
    })?
}

pub(crate) fn guide_order_keys(
    owner: Owner,
    scope: &Scope,
    list: &ListId,
) -> HashMap<String, usize> {
    store(owner)
        .map(|s| s.guide_order_keys(scope, list))
        .unwrap_or_default()
}

pub(crate) fn guide_order(owner: Owner, keys: &HashMap<String, usize>) -> Option<Vec<usize>> {
    store(owner)?.guide_order(keys)
}

pub(crate) fn invalidate_changed_guide_order(owner: Owner, keys: &HashMap<String, usize>) {
    if let Some(s) = store(owner) {
        s.invalidate_changed_guide_order(keys);
    }
}

pub(crate) fn draft_playlist(owner: Owner, channel: usize) -> Option<String> {
    store(owner)?.draft_playlist(channel)
}

pub(crate) fn inline_layout(owner: Owner) -> (f32, f32, f32) {
    (
        crate::root::guide::header_now().0,
        crate::root::guide::rail_width(owner),
        crate::root::guide::groups_width(owner),
    )
}

/// Saves whether the guide was in Groups before a reorder preview closes the
/// guide columns, so the organization store can restore that pane on return.
pub(crate) fn hooks(
    ui: nsh_core::prelude::Owner,
) -> crate::stores::organization::OrganizationHooks {
    let guide_order_keys_fn = move |scope: &Scope, list: &ListId| {
        crate::root::shared::data_version(ui);
        let catalog = crate::wiring::runtime_owner::schedule();
        let channels = crate::root::guide::list_rc(ui);
        let combined =
            crate::wiring::data::combined::active(&crate::wiring::runtime_owner::runtime());
        let view_gone = match scope {
            Scope::AllFavorites => !combined,
            Scope::Playlist(_, Kind::Favorites) => combined,
            Scope::Playlist(..) => false,
        };
        if view_gone || &ListId::of(channels.entry(), &*catalog) != list {
            return HashMap::new();
        }
        channels
            .channels()
            .iter()
            .filter_map(|&ch| match scope {
                Scope::Playlist(source, _) => {
                    let target = crate::wiring::viewing::live_target(ui, ch)?;
                    (target.source == source.0).then_some((target.id, ch))
                }
                Scope::AllFavorites => Some((catalog.channel_key(ch)?, ch)),
            })
            .collect()
    };
    let leave_fullscreen = move || {
        let from_player = crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen;
        if from_player {
            crate::root::channels_list::close(ui);
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::ReturnToBrowse,
                ),
            );
        }
        from_player
    };
    let guide_placement = move |list: ListId| {
        let return_to_groups =
            crate::root::guide::focus_untracked(ui).pane == iptv_presentation::guide::Pane::Groups;
        let entry = list.find(&*crate::wiring::runtime_owner::schedule());
        crate::guide::lists::preview(ui, entry);
        crate::root::guide::command(
            ui,
            crate::root::guide::GuideCommand::CloseColumns { clear_hint: true },
        );
        Placement::Guide {
            list,
            return_to_groups,
        }
    };
    crate::stores::organization::OrganizationHooks {
        settings_guarded: Rc::new(move |done| {
            crate::wiring::navigation::settings_guarded(ui, done);
        }),
        reorder_favorite: Rc::new(move |id, to| {
            crate::guide::favorites::reorder(ui, id, to);
        }),
        prepare_playlist_reorder: Rc::new(move || {
            if crate::root::settings_screen::is_open(ui) {
                crate::root::settings_screen::close(ui);
            }
            crate::root::channels_list::close(ui);
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::Restore(
                    crate::ViewMode::Guide,
                )),
            );
            crate::guide::lists::open_groups(ui);
            crate::playback::browse_playback::hold(ui);
        }),
        prepare_group_reorder: Rc::new(move |list| {
            leave_fullscreen();
            if let Some(entry) = list.resolve(&*crate::wiring::runtime_owner::schedule()) {
                crate::guide::lists::preview(ui, entry);
            }
            crate::guide::lists::open_groups(ui);
            crate::playback::browse_playback::hold(ui);
        }),
        prepare_context_reorder: Rc::new(move |scope, list, focus| {
            let from_player = leave_fullscreen();
            let placement = guide_placement(list.clone());
            let keys = guide_order_keys_fn(scope, list);
            if from_player
                && let Some(id) = focus
                && let Some(&channel) = keys.get(id)
            {
                let now = crate::root::guide::focus_now_untracked(ui);
                crate::guide::lists::tap(ui, channel, now);
            }
            crate::playback::browse_playback::hold(ui);
            (placement, keys)
        }),
        guide_order_keys: Rc::new(guide_order_keys_fn),
        reorder_placement: Rc::new(move |kind, list| {
            if nsh_core::prelude::idiom() != nsh_core::platform::Idiom::Tv
                || crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen
            {
                Placement::Panel(list)
            } else if *kind == Kind::Groups {
                crate::guide::lists::open_groups(ui);
                Placement::Groups
            } else {
                guide_placement(list)
            }
        }),
        open_groups_on_close: Rc::new(move || {
            crate::guide::lists::open_groups(ui);
        }),
        entry_name: Rc::new(move |list| {
            crate::root::shared::guide_data(ui);
            let catalog = crate::wiring::runtime_owner::schedule();
            crate::guide::lists::entry_name(list.find(&*catalog), &*catalog)
        }),
        is_top_overlay: Rc::new(move || {
            crate::wiring::navigation::top_overlay(ui)
                == Some(crate::kit::overlay::Overlay::Organization)
        }),
    }
}

pub(crate) fn drag_callbacks(ui: nsh_core::prelude::Owner, for_guide: bool) -> DragCallbacks {
    let owner = ui;
    DragCallbacks {
        can_grab: Rc::new(move || {
            let Some(s) = store(owner) else {
                return false;
            };
            s.read_screen(|open| {
                crate::drag_editing()
                    && open.editor.reorder.is_some()
                    && !is_contents_hidden(open)
                    && (!for_guide || guide_order_accessible(ui))
            })
            .unwrap_or(false)
        }),
        guide_closed: Rc::new(move || for_guide && !guide_order_accessible(ui)),
        contents_hidden: Rc::new(move || {
            store(owner)
                .and_then(|s| s.read_screen(is_contents_hidden))
                .unwrap_or(false)
        }),
        rows_len: Rc::new(move || {
            store(owner)
                .and_then(|s| s.read_screen(|o| o.editor.rows().len()))
                .unwrap_or(0)
        }),
        start: Rc::new(move |from| store(owner).and_then(|s| s.drag_start(from))),
        move_to: Rc::new(move |id, to| {
            if let Some(s) = store(owner) {
                s.drag_move(id, to);
            }
        }),
        finish: Rc::new(move |id, from, canceled| {
            if let Some(s) = store(owner) {
                s.drag_finish(id, from, canceled);
            }
        }),
    }
}
