//! Root wiring for [`MenuStore`].

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_presentation::lists::ListId;
use iptv_presentation::menu::Origin;
use iptv_runtime::Runtime;
use iptv_runtime::model::SourceId;
use nsh_core::prelude::*;

use crate::ViewMode;
use crate::shell::ports::menu::LiveMenuPort;
use crate::shell::ports::{LiveNoticePort, LiveTaskPort};
use crate::stores::menu::{MenuHooks, MenuOrgAction, MenuRecordingAction, MenuStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<MenuStore> {
    owner.run(WindowSet::lookup).menu()
}

/// Creates a window's [`MenuStore`] with its live port, hooks, and reactive sync effects.
pub(crate) fn build_menu_store(
    ui: nsh_core::prelude::Owner,
    rt: Rc<Runtime>,
    surface: usize,
) -> MenuStore {
    let catalog = Rc::clone(&rt);
    let hooks = MenuHooks {
        sports_rows: Rc::new(move |panel| crate::root::sports::store(ui)?.panel_rows(panel)),
        sports_closed: Rc::new(move || {
            if let Some(store) = crate::root::sports::store(ui) {
                store.panel_closed();
            }
        }),
        sports_choose: Rc::new(move |panel, item| {
            if let iptv_presentation::sports::Panel::CandidatesExhausted(event) = panel {
                use iptv_presentation::menu::SportsItem;
                match item {
                    SportsItem::Guide => {
                        crate::root::sports_watch::stop_rejected_candidate(ui, event)
                    }
                    SportsItem::LiveGames => crate::root::play_bar::open_live_games(ui),
                    _ => {}
                }
            }
            crate::root::sports::store(ui)
                .map_or(iptv_presentation::sports::PanelOutcome::Close, |store| {
                    store.panel_choose(panel, item)
                })
        }),
        clock_text: Rc::new(crate::clock),
        guide_context: Rc::new(move || {
            let focus = crate::root::guide::focus(ui);
            let (now, cursor) = (focus.now, focus.cursor);
            let list = crate::root::guide::list_rc(ui);
            let (entry, empty) = (list.entry(), list.is_empty());
            let focused = crate::guide::lists::focused_channel(ui);
            (now, cursor, entry, empty, focused)
        }),
        guide_tap: Rc::new(move |ch, minute| crate::guide::lists::tap(ui, ch, minute)),
        guide_contains_channel: Rc::new(move |ch| {
            crate::root::guide::list_rc(ui).row_of(ch).is_some()
        }),
        now_minute: Rc::new(crate::guide::clock::now_minute),
        program_description: Rc::new(crate::guide::header::program_description),
        guide_offset: Rc::new(crate::playback::player::guide_offset),
        allow_guide_channel: Rc::new(crate::playback::player::allow_guide_channel),
        missing_favorites_banner: Rc::new(move || {
            crate::guide::missing_favorites::banner_shown(ui)
        }),
        missing_favorites_confirm: Rc::new(move || {
            crate::guide::missing_favorites::confirm_removal(ui);
        }),
        missing_favorites_dismiss: Rc::new(move || {
            crate::guide::missing_favorites::dismiss(ui);
        }),
        playback_context: Rc::new(move || {
            (
                crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen,
                crate::root::player::playing_untracked(ui),
            )
        }),
        hold_browse_playback: Rc::new(move || crate::playback::browse_playback::hold(ui)),
        can_open_player_window: Rc::new(move |ch| {
            !crate::root::guide::facts(ui).is_some_and(|guide| guide.game_guide.is_some())
                && crate::playback::player_windows::can_open(ui, ch)
        }),
        open_player_window: Rc::new(move |ch| crate::playback::player_windows::open(ui, ch)),
        select_archive: Rc::new(move |list, ch, program, playing_context| {
            if !playing_context
                && crate::root::guide::store(ui)
                    .is_some_and(|guide| untracked(|| guide.facts().game_guide).is_some())
            {
                if let Some(option) = crate::guide::lists::game_guide_option(ui, ch, program) {
                    crate::root::sports_watch::watch_guide_listing(ui, option, ch, Some(program));
                }
            } else {
                crate::playback::archive_playback::select(ui, list, ch, program, playing_context);
            }
        }),
        live_target: Rc::new(move |ch| crate::root::live_tune::live_target(ui, ch)),
        stored_channel: Rc::new(move |ch| {
            catalog
                .search_channel_identity(&*catalog.schedule(), ch)
                .filter(|id| id.incarnation().is_some())
        }),
        shown_source: Rc::new(move || crate::root::shared::library_shown_untracked(ui)),
        is_favorite: Rc::new(move |ch| crate::root::shared::favorites_contains(ui, ch)),
        recording_channel_action: Rc::new(move |origin| {
            crate::root::recordings::channel_menu_action(ui, origin)
        }),
        recording_details_can_record: Rc::new(move |origin, now| {
            crate::root::recordings::details_can_record(ui, origin, now)
        }),
        recording_action: Rc::new(move |action| match action {
            MenuRecordingAction::Remember(origin) => {
                crate::root::recordings::remember(ui, origin);
                true
            }
            MenuRecordingAction::RecordOrigin(origin) => {
                crate::root::recordings::record_origin(ui, origin);
                true
            }
            MenuRecordingAction::RecordDetails(origin) => {
                crate::root::recordings::record_details(ui, origin);
                true
            }
            MenuRecordingAction::PerformChannel(origin, item) => {
                crate::root::recordings::perform_channel_action(ui, origin, item)
            }
        }),
        parental_block: Rc::new(move |target| {
            if let Some(p) = ui.run(WindowSet::lookup).parental() {
                p.block(target, true);
            }
        }),
        parental_manage: Rc::new(move || {
            if let Some(p) = ui.run(WindowSet::lookup).parental() {
                p.manage();
            }
        }),
        settings_guarded: Rc::new(move |done| {
            crate::wiring::navigation::settings_guarded(ui, done);
        }),
        open_settings: Rc::new(move || crate::root::settings_screen::open(ui)),
        open_playlist_guide_actions: Rc::new(move |id| {
            crate::root::playlists::open_only(
                ui,
                id,
                iptv_presentation::library::playlists::Only::GuideActions,
            );
        }),
        open_search: Rc::new(move || crate::root::search::open(ui)),
        open_favorites_editor: Rc::new(move |list, ch| {
            if let Some(fe) = ui.run(WindowSet::lookup).main(|main| main.favorites_editor) {
                fe.open(list, ch);
            }
        }),
        open_guide_assign: Rc::new(move |ch| {
            if let Some(ga) = ui.run(WindowSet::lookup).main(|main| main.guide_assign) {
                ga.open(ch);
            }
        }),
        open_custom_group_create: Rc::new(move |source| {
            if let Some(cg) = ui.run(WindowSet::lookup).main(|main| main.custom_groups) {
                cg.open(source);
            }
        }),
        open_custom_group_copy: Rc::new(move |source, channels| {
            if let Some(cg) = ui.run(WindowSet::lookup).main(|main| main.custom_groups) {
                cg.open_copy(source, channels);
            }
        }),
        organization_action: Rc::new(move |action| match action {
            MenuOrgAction::SetBlock {
                source,
                kind,
                id,
                blocked,
            } => crate::root::organization::set_block(ui, source, kind, id, blocked),
            MenuOrgAction::OpenContextReorder { scope, focus, list } => {
                crate::root::organization::open_context_reorder(ui, scope, focus, list);
            }
            MenuOrgAction::OpenMode {
                source,
                kind,
                focus,
                mode,
            } => crate::root::organization::open_mode(ui, source, kind, focus, mode),
            MenuOrgAction::OpenSort { source, kind, list } => {
                crate::root::organization::open_sort(ui, source, kind, list);
            }
            MenuOrgAction::OpenGroupReorder {
                source,
                focus,
                list,
            } => crate::root::organization::open_group_reorder(ui, source, focus, list),
            MenuOrgAction::OpenGroups { source, focus } => {
                crate::root::organization::open(
                    ui,
                    source,
                    iptv_library::OrganizationScope::Groups,
                    focus,
                );
            }
            MenuOrgAction::RenameGroup {
                source,
                incarnation,
                id,
            } => {
                crate::root::organization::rename_group(ui, source, incarnation, id);
            }
            MenuOrgAction::RenameChannel { channel, name } => {
                crate::root::organization::rename_channel(ui, channel, name);
            }
            MenuOrgAction::OpenPlaylistReorder(preferred) => {
                crate::root::organization::open_playlist_reorder(ui, preferred);
            }
        }),
    };
    MenuStore::new(
        surface,
        LiveMenuPort::new(rt),
        LiveTaskPort,
        LiveNoticePort,
        hooks,
    )
}

/// Binds reactive external-state sync for `store` after [`WindowSet::provide`].
pub(crate) fn bind(owner: Owner, store: MenuStore) {
    effect(move || {
        store.is_menu_open();
        crate::root::shared::guide_data(owner);
        crate::root::shared::library_version(owner);
        crate::root::shared::settings_version(owner);
        crate::root::shared::with_favorites(owner, |_| {});
        crate::root::guide::focus_now(owner);
        crate::root::player_windows::subscribe(owner);
        crate::root::multiview::subscribe(owner);
        crate::root::recordings::subscribe(owner);
        store.track_sports();
        untracked(|| {
            store.on_external_changed();
            store.sync_rows();
        });
    });
}

/// Opens a Sports panel as this window's context menu.
pub(crate) fn open_sports(
    owner: Owner,
    panel: iptv_presentation::sports::Panel,
    playing_context: bool,
) -> bool {
    store(owner).is_some_and(|s| s.open_sports(panel, playing_context))
}

pub(crate) fn is_sports_program_details(owner: Owner) -> bool {
    use iptv_presentation::sports::Panel;

    matches!(
        untracked(|| store(owner).and_then(|s| s.sports_panel())),
        Some((Panel::Game { .. }, true))
    )
}

/// Closes the context menu if it shows a Sports panel.
pub(crate) fn close_sports(owner: Owner) {
    if let Some(s) = store(owner)
        && s.sports_panel().is_some()
    {
        s.close_silent();
    }
}

pub(crate) fn is_menu_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_menu_open())
}

pub(crate) fn is_playlist_popup_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_playlist_popup_open())
}

pub(crate) fn is_description_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_description_open())
}

pub(crate) fn is_description_open_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_description_open_untracked())
}

pub(crate) fn has_horizontal_stepper(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.has_horizontal_stepper())
}

pub(crate) fn open_description(owner: Owner, origin: Origin) {
    if let Some(s) = store(owner) {
        s.open_description(origin);
    }
}

pub(crate) fn close_description(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close_description();
    }
}

pub(crate) fn has_group_options(owner: Owner, entry: usize) -> bool {
    store(owner).is_some_and(|s| s.has_group_options(entry))
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn open_channel(owner: Owner, channel: usize) {
    if let Some(s) = store(owner) {
        s.open_channel(channel);
    }
}

pub(crate) fn open_at(owner: Owner, channel: usize) {
    if let Some(s) = store(owner) {
        s.open_at(channel);
    }
}

pub(crate) fn open_timeline_context(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open_timeline_context();
    }
}

pub(crate) fn open_group_options(owner: Owner, entry: usize) -> bool {
    store(owner).is_some_and(|s| s.open_group_options(entry))
}

pub(crate) fn open_playlist_options(owner: Owner, id: SourceId) {
    crate::root::playlists::open_only(
        owner,
        id,
        iptv_presentation::library::playlists::Only::Actions {
            manual_order: crate::wiring::settings::playlists_by_hand(),
        },
    );
}

pub(crate) fn open_playlist_order(owner: Owner, id: SourceId) {
    if let Some(s) = store(owner) {
        s.open_playlist_order(id);
    }
}

pub(crate) fn empty_group_settings_available(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.empty_group_settings_available())
}

pub(crate) fn open_empty_group_settings(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.open_empty_group_settings())
}

pub(crate) fn offer_external_player_reset(owner: Owner, list: ListId) {
    if let Some(s) = store(owner) {
        s.offer_external_player_reset(list);
    }
}

pub(crate) fn back(owner: Owner) {
    if let Some(s) = store(owner) {
        s.back();
    }
}

pub(crate) fn close(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close();
    }
}

pub(crate) fn close_silent(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close_silent();
    }
}

pub(crate) fn catalog_changed(owner: Owner) {
    if let Some(s) = store(owner) {
        s.catalog_changed();
    }
}

pub(crate) fn invalidate_shifted_context(
    owner: Owner,
    before: Rc<dyn Schedule>,
    after: Rc<dyn Schedule>,
) {
    if let Some(s) = store(owner) {
        s.invalidate_shifted_context(before, after);
    }
}

pub(crate) fn key_description(owner: Owner, action: iptv_nav::Action) {
    if let Some(s) = store(owner) {
        s.key_description(action);
    }
}

pub(crate) fn key_menu(owner: Owner, action: iptv_nav::Action) {
    if let Some(s) = store(owner) {
        s.key_menu(action);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn perform(owner: Owner, item: iptv_presentation::menu::MenuItem) {
    if let Some(s) = store(owner) {
        s.perform(item, crate::stores::menu::MenuActivation::SELECT);
    }
}

pub(crate) fn has_focused_channel_answer(ui: Owner) -> bool {
    untracked(|| {
        let menu = store(ui)?;
        menu.sports_panel()?;
        let view = menu.panel_view();
        let focused = view.rows.get(view.focus?)?;
        (focused.enabled && focused.tag == Some(iptv_presentation::sports::PanelTag::Confirmed))
            .then_some(())
    })
    .is_some()
}
