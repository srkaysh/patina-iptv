//! Root coordinator for [`GuideStore`].

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_presentation::browse::{Columns, Outcome};
use iptv_presentation::browse_playback::{BrowsePlayback, Effect as BrowseEffect, PanAnchor};
use iptv_presentation::guide::{Focus, Pane};
use iptv_presentation::lists::{ChannelList, ListId, ListView};
use nsh_core::prelude::*;

use crate::kit::guide_appearance::NowLine;
pub(crate) use crate::stores::guide::{
    FocusStep, GuideCommand, GuideFacts, GuideHooks, GuideStore,
};
use crate::stores::window::WindowSet;

fn hooks(owner: Owner) -> GuideHooks {
    GuideHooks {
        rail_items: Rc::new(move || crate::guide::lists::rail(owner)),
        tap_rail: Rc::new(move |index| crate::guide::lists::tap_rail(owner, index)),
        guide_header: Rc::new(guide_header_now),
        surface_bg: Rc::new(move |color| crate::root::chrome::surface(owner, color)),
        overlay_alpha_setting: Rc::new(move || {
            crate::theme::overlay_alpha(&crate::wiring::settings_wiring::read(owner))
        }),
        guide_chrome_pointer_events: Rc::new(
            crate::wiring::navigation::guide_chrome_pointer_events,
        ),
        columns_shown: Rc::new(move || crate::guide::lists::columns_shown(owner)),
        visible_entries: Rc::new(move || crate::guide::lists::visible_entries(owner)),
        activate_entry: Rc::new(move |entry| crate::guide::lists::activate_entry(owner, entry)),
        tap_entry: Rc::new(move |entry| crate::guide::lists::tap_entry(owner, entry)),
        open_group_options: Rc::new(move |entry| {
            crate::wiring::navigation::open_group_options(owner, entry);
        }),
        backdrop_clear: Rc::new(move || crate::root::player::backdrop_clear(owner)),
        player_rect: Rc::new(move || crate::root::player::layout_rect(owner, 0)),
        video_under_page: crate::host::video_under_page(),
        has_active_playback: Rc::new(move || crate::root::player::can_return(owner)),
        mode: Rc::new(move || crate::root::chrome::mode(owner)),
        enter_fullscreen: Rc::new(move || {
            crate::root::chrome::apply(
                owner,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::EnterFullscreen,
                ),
            );
        }),
        show_playing_panel: Rc::new(move || crate::root::panels::show_playing(owner)),
        now_ms: Rc::new(move || crate::root::shared::now_ms(owner)),
        guide_data: Rc::new(move || crate::root::shared::guide_data(owner)),
        game_guide_includes: Rc::new(move |channel, program| {
            crate::guide::lists::game_guide_option(owner, channel, program).is_some()
        }),
        guide_pages: Rc::new(move || crate::root::shared::guide_pages(owner)),
        data_version: Rc::new(move || crate::root::shared::data_version(owner)),
        library_version: Rc::new(move || crate::root::shared::library_version(owner)),
        single_playlist_name: Rc::new(move || {
            let shown = crate::root::shared::library_shown(owner)?;
            iptv_runtime::data::library::playlists(&crate::wiring::runtime_owner::runtime())
                .ok()?
                .into_iter()
                .find(|playlist| playlist.id == shown)
                .map(|playlist| playlist.name)
        }),
        catalog: Rc::new(crate::wiring::runtime_owner::schedule),
        channel_label: Rc::new(move |name| {
            if list_entry(owner) == iptv_presentation::lists::RECENT
                && let Some(label) = crate::kit::listing_labels::history_channel_label(
                    &name,
                    None,
                    crate::root::sports_watch::score_privacy(owner),
                )
            {
                return label;
            }
            name
        }),
        list_view: Rc::new(move || crate::guide::lists::view(owner)),
        favorites_contains: Rc::new(move |ch| crate::root::shared::favorites_contains(owner, ch)),
        remove_favorite: Rc::new(move |key| {
            let surface = crate::root::player::surface(owner).unwrap_or(0);
            crate::guide::favorites::remove_with_undo(surface, key);
        }),
        inline_order_open: Rc::new(move || crate::root::organization::inline_order_open(owner)),
        guide_order_open: Rc::new(move || crate::root::organization::guide_order_open(owner)),
        open_menu: Rc::new(move || crate::wiring::navigation::open_menu(owner)),
        key_stats: Rc::new(move || crate::root::chrome::stats(owner)),
        open_groups: Rc::new(move || {
            if !crate::guide::lists::back_from_game_guide(owner) {
                crate::guide::lists::open_groups(owner);
            }
        }),
        open_rail: Rc::new(move || crate::guide::lists::open_rail(owner, None)),
        show_channel_logos: Rc::new(move || show_channel_logos(owner)),
        show_channel_numbers: Rc::new(move || crate::guide::lists::numbers_shown(owner)),
        now_line: Rc::new(move || {
            let settings = crate::wiring::settings_wiring::read(owner);
            match settings.choice(
                iptv_settings::keys::GUIDE_NOW_LINE,
                &iptv_settings::Target::Global,
            ) {
                "hidden" => NowLine::Hidden,
                "time_bar" => NowLine::TimeBar,
                _ => NowLine::Grid,
            }
        }),
        font_factor: Rc::new(crate::kit::scale::font_factor),
        playing_channel: Rc::new(move || crate::root::player::playing(owner)),
        recording_badge: Rc::new(move |ch, p| crate::root::recordings::badge(owner, ch, p)),
        in_archive: Rc::new(crate::in_archive),
        forgo_preview: Rc::new(move || crate::guide::lists::forgo_preview(owner)),
        settle_list: Rc::new(move || crate::guide::lists::settle(owner)),
        watch_focused: Rc::new(move || watch_focused(owner)),
        open_timeline_context: Rc::new(move || {
            crate::wiring::navigation::open_timeline_context(owner)
        }),
        open_menu_at: Rc::new(move |ch| crate::wiring::navigation::open_menu_at(owner, ch)),
        draft_playlist: Rc::new(move |ch| crate::root::organization::draft_playlist(owner, ch)),
        drag_callbacks: Rc::new(move || crate::root::organization::drag_callbacks(owner, true)),
        guide_order_scope: Rc::new(move || crate::root::organization::guide_order_scope(owner)),
        guide_order_keys: Rc::new(move |scope, list| {
            crate::root::organization::guide_order_keys(owner, scope, list)
        }),
        invalidate_changed_guide_order: Rc::new(move |keys| {
            crate::root::organization::invalidate_changed_guide_order(owner, keys);
        }),
        guide_order: Rc::new(move |keys| crate::root::organization::guide_order(owner, keys)),
        guide_order_focus: Rc::new(move || crate::root::organization::guide_order_focus(owner)),
        browse_dragged: Rc::new(move || crate::playback::browse_playback::dragged(owner)),
        browse_activity: Rc::new(move || crate::playback::browse_playback::activity(owner)),
        want_page: Rc::new(|minute| {
            let catalog = crate::wiring::runtime_owner::schedule();
            crate::wiring::data::pages::want(&*catalog, minute);
        }),
        list_name: Rc::new(move || crate::guide::lists::list_name(owner)),
        pointer_input: Rc::new(move || {
            crate::root::chrome::apply(owner, crate::root::chrome::ChromeCommand::PointerInput)
        }),
        focused_channel_untracked: Rc::new(move || {
            untracked(|| crate::guide::lists::focused_channel(owner))
        }),
        missing_favorites_banner: Rc::new(move || {
            crate::guide::missing_favorites::banner_missing(owner)
        }),
        missing_favorites_summary: Rc::new(crate::guide::missing_favorites::summary),
        missing_favorites_empty: Rc::new(move || {
            crate::guide::missing_favorites::empty_offers_removal(owner)
        }),
        missing_favorites_empty_text: Rc::new(|| {
            crate::guide::missing_favorites::empty_text(&crate::guide::favorites::missing())
        }),
        missing_favorites_confirm_removal: Rc::new(move || {
            crate::guide::missing_favorites::confirm_removal(owner);
        }),
        missing_favorites_dismiss: Rc::new(move || {
            crate::guide::missing_favorites::dismiss(owner);
        }),
        empty_group_settings_available: Rc::new(move || {
            crate::wiring::navigation::empty_group_settings_available(owner)
        }),
        open_empty_group_settings: Rc::new(move || {
            crate::wiring::navigation::open_empty_group_settings(owner);
        }),
        is_tui_mode: crate::host::is_tui_mode(),
    }
}

pub(crate) fn show_channel_logos(owner: Owner) -> bool {
    crate::wiring::settings_wiring::read(owner).bool(
        iptv_settings::keys::GUIDE_SHOW_LOGOS,
        &iptv_settings::Target::Global,
    )
}

pub(crate) fn channel_logo(owner: Owner, channel: Option<usize>) -> String {
    crate::root::shared::guide_data(owner);
    channel
        .and_then(|ch| crate::wiring::runtime_owner::schedule().channel_logo(ch))
        .unwrap_or_else(crate::kit::content_image::no_logo)
}

/// The header in the window now (reactive): the guide's scale and the
/// viewer's text size decide the layout and how tall the header is.
pub(crate) fn guide_header_now() -> crate::kit::layout::GuideHeader {
    crate::guide::panels::guide_header_for(crate::kit::scale::text_factor())
}

/// The header's height and the preview's width and height now (reactive).
pub(crate) fn header_now() -> (f32, f32, f32) {
    let g = guide_header_now();
    (g.height, g.preview.0, g.preview.1)
}

/// The rectangle the video layer occupies in guide mode (x, y, width,
/// height): the preview, below the status bar.
pub(crate) fn preview_rect() -> (f32, f32, f32, f32) {
    let top = safe_area().top.0;
    let (_, w, h) = header_now();
    (
        crate::kit::layout::PREVIEW_MARGIN,
        top + crate::kit::layout::PREVIEW_MARGIN,
        w,
        h,
    )
}

pub(crate) fn groups_width(owner: Owner) -> f32 {
    store(owner).map_or(0.0, crate::guide::panels::groups_width)
}

pub(crate) fn build_guide_store(owner: Owner) -> GuideStore {
    let initial = Rc::new(ChannelList::build(
        iptv_presentation::lists::ALL,
        &*crate::wiring::runtime_owner::schedule(),
        &[],
        &[],
    ));
    GuideStore::new(initial, hooks(owner))
}

pub(crate) fn build_secondary_guide_store(parent: Owner, local: Owner) -> GuideStore {
    let local_hooks = hooks(local);
    store(parent)
        .map(|s| GuideStore::new_secondary(s, local_hooks.clone()))
        .unwrap_or_else(|| GuideStore::new(Rc::new(ChannelList::new(0, Vec::new())), local_hooks))
}

pub(crate) fn rail_width(owner: Owner) -> f32 {
    store(owner).map_or(0.0, crate::guide::rail::width)
}

pub(crate) fn store(owner: Owner) -> Option<GuideStore> {
    owner.run(WindowSet::lookup).guide()
}

pub(crate) fn facts(owner: Owner) -> Option<GuideFacts> {
    store(owner).map(|s| s.facts())
}

pub(crate) fn focus(owner: Owner) -> Focus {
    store(owner).map(|s| s.focus()).unwrap_or_default()
}

pub(crate) fn focus_untracked(owner: Owner) -> Focus {
    store(owner)
        .map(|s| s.focus_untracked())
        .unwrap_or_default()
}

pub(crate) fn focus_now(owner: Owner) -> i32 {
    store(owner).map_or(0, |s| s.focus_now())
}

pub(crate) fn focus_now_untracked(owner: Owner) -> i32 {
    store(owner).map_or(0, |s| s.focus_now_untracked())
}

pub(crate) fn focus_channel(owner: Owner) -> usize {
    store(owner).map_or(0, |s| s.focus_channel())
}

pub(crate) fn focus_channel_untracked(owner: Owner) -> usize {
    store(owner).map_or(0, |s| s.focus_channel_untracked())
}

pub(crate) fn focus_pane(owner: Owner) -> Pane {
    store(owner).map_or(Pane::Guide, |s| s.focus_pane())
}

pub(crate) fn list_rc(owner: Owner) -> Rc<ChannelList> {
    store(owner)
        .map(|s| s.list_rc())
        .unwrap_or_else(|| Rc::new(ChannelList::new(0, Vec::new())))
}

pub(crate) fn list_rc_untracked(owner: Owner) -> Rc<ChannelList> {
    store(owner)
        .map(|s| untracked(|| s.list_rc()))
        .unwrap_or_else(|| Rc::new(ChannelList::new(0, Vec::new())))
}

pub(crate) fn list_len(owner: Owner) -> usize {
    store(owner).map_or(0, |s| s.list_len())
}

pub(crate) fn list_entry(owner: Owner) -> usize {
    store(owner).map_or(0, |s| s.list_entry())
}

pub(crate) fn list_entry_untracked(owner: Owner) -> usize {
    store(owner).map_or(0, |s| s.list_entry_untracked())
}

/// Identity of the mounted list in the caller's catalog snapshot.
pub(crate) fn list_id_untracked(owner: Owner, catalog: &dyn Schedule) -> ListId {
    ListId::of(list_entry_untracked(owner), catalog)
}

pub(crate) fn list_channel(owner: Owner, row: usize) -> Option<usize> {
    store(owner).and_then(|s| s.list_channel(row))
}

pub(crate) fn list_channel_untracked(owner: Owner, row: usize) -> Option<usize> {
    store(owner).and_then(|s| s.list_channel_untracked(row))
}

pub(crate) fn visible_rows(owner: Owner) -> Option<(usize, usize)> {
    store(owner).and_then(|s| s.visible_rows())
}

pub(crate) fn visible_rows_untracked(owner: Owner) -> Option<(usize, usize)> {
    store(owner).and_then(|s| s.visible_rows_untracked())
}

/// See [`GuideStore::settle_opening`].
pub(crate) fn settle_opening(owner: Owner, channel: usize) -> Option<usize> {
    store(owner).and_then(|s| s.settle_opening(channel))
}

/// Whether the focused row is only the app's default (the combined guide
/// fills in), and how far the startup list is decided.
pub(crate) fn defaults(owner: Owner) -> (bool, iptv_presentation::lists::Opening) {
    store(owner).map_or((false, iptv_presentation::lists::Opening::Settled), |s| {
        s.defaults()
    })
}

pub(crate) fn bump_preview_wait(owner: Owner) -> u64 {
    store(owner).map_or(0, |s| s.bump_preview_wait())
}

pub(crate) fn preview_wait_matches(owner: Owner, generation: u64) -> bool {
    store(owner).is_some_and(|s| s.preview_wait_matches(generation))
}

pub(crate) fn browse_playback_untracked(owner: Owner) -> BrowsePlayback {
    store(owner)
        .map(|s| s.browse_playback_untracked())
        .unwrap_or_default()
}

pub(crate) fn browse_deadline_untracked(owner: Owner) -> Option<u64> {
    store(owner).and_then(|s| s.browse_deadline_untracked())
}

pub(crate) fn autoplay_held(owner: Owner) -> Option<Option<String>> {
    store(owner).and_then(|s| s.autoplay_held())
}

pub(crate) fn pan_anchor(owner: Owner) -> Option<PanAnchor> {
    store(owner).and_then(|s| s.pan_anchor())
}

pub(crate) fn pan_anchor_untracked(owner: Owner) -> Option<PanAnchor> {
    store(owner).and_then(|s| s.pan_anchor_untracked())
}

pub(crate) fn browse_tick(owner: Owner, now_ms: u64) -> Option<BrowseEffect> {
    store(owner).and_then(|s| s.browse_tick(now_ms))
}

pub(crate) fn step_focus(
    owner: Owner,
    cols: &Columns,
    view: &ListView,
    step: FocusStep,
) -> Outcome {
    store(owner).map_or(Outcome::None, |s| s.step_focus(cols, view, step))
}

pub(crate) fn focus_preview(owner: Owner, has_active_playback: bool) -> bool {
    store(owner).is_some_and(|s| s.focus_preview(has_active_playback))
}

pub(crate) fn command(owner: Owner, cmd: GuideCommand) {
    if let Some(store) = store(owner) {
        store.command(cmd);
    }
}

/// OK or a tap on the focused program: a live one plays (OK on the
/// channel already playing goes full screen). An available replay plays
/// from the archive. Other listings open their details.
pub(crate) fn watch_focused(ui: Owner) {
    let Some(surface) = crate::root::player::surface(ui) else {
        return;
    };
    let view = crate::guide::lists::view(ui);
    let focus = focus(ui);
    let (row, program, now) = (focus.channel, focus.program(&view), focus.now);
    let Some(channel) = view.channel(row) else {
        return;
    };
    let live = (crate::root::player::playback(ui) == crate::Playback::Live)
        .then(|| crate::root::player::playing(ui))
        .flatten();
    let mut selection = crate::guide::ProgramSelection::for_program(
        &program,
        now,
        view.catchup_days(row),
        channel,
        live,
    );
    // A player window plays live only: a past program shows its details.
    if surface != 0 && selection == crate::guide::ProgramSelection::Replay {
        selection = crate::guide::ProgramSelection::Unavailable;
    }
    match crate::guide::lists::select_game_listing(
        ui,
        crate::guide::lists::GameListingEntry::GuideOk(selection),
        channel,
        program,
    ) {
        crate::guide::lists::GameListingRoute::Ordinary => {}
        crate::guide::lists::GameListingRoute::Watched => return,
        crate::guide::lists::GameListingRoute::Refused => {
            selection = crate::guide::ProgramSelection::Unavailable;
        }
    }
    if selection == crate::guide::ProgramSelection::AlreadyLive {
        use crate::root::live_tune::{BrowseReport, on_browse};
        on_browse(ui, BrowseReport::Chose(Some(channel)));
        on_browse(ui, BrowseReport::ReturnedToCurrent);
    }
    match selection {
        crate::guide::ProgramSelection::AlreadyLive
            if crate::playback::external_player::maybe_open(ui, channel, None) => {}
        crate::guide::ProgramSelection::AlreadyLive => {
            crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
        }
        crate::guide::ProgramSelection::Live => {
            crate::playback::browse_playback::select(ui, channel)
        }
        crate::guide::ProgramSelection::Replay => {
            let list = list_id_untracked(ui, &**view.catalog());
            crate::playback::archive_playback::select(ui, list, channel, program, false);
        }
        crate::guide::ProgramSelection::Upcoming | crate::guide::ProgramSelection::Unavailable => {
            let origin = iptv_presentation::menu::Origin {
                channel,
                program_start: program.start,
            };
            crate::root::menu::open_description(ui, origin);
        }
    }
}
