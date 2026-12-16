//! The list the guide shows (`iptv_core::lists`) and the guide screen's
//! keys across the rail, the groups column and the grid
//! (`iptv_presentation::browse`).
//!
//! `crate::wiring::runtime_owner::schedule()` stays the full catalog: `Ui::playing`, `Ui::play`,
//! search and the player use catalog channels. The focus works on rows of
//! [`Ui::list`] through [`view`]; [`focused_channel`] maps back. The list
//! is rebuilt when the selection, the catalog or the favorites change,
//! and the focus stays on its channel by key. In the combined guide a row
//! nobody chose is not followed: the focus stays on the first row.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use iptv_core::guide::{GroupName, Schedule};
use iptv_core::lists::group_of;
use iptv_core::vod::{Kind as VodKind, Shelf};
use iptv_presentation::browse::{
    Columns, Outcome, RailItem, VodAvailability, rail_items_with_sports,
};
use iptv_presentation::channel_list::ChannelList as PlayerList;
use iptv_presentation::guide::{Focus, Move, Pane};
use iptv_presentation::lists::{
    ALL, ChannelList, Entry, FAVORITES, ListId, ListView, Opening, VisibleEntries, entry_count,
    resume_entry,
};
use iptv_settings::{Settings, Target, keys};
use nsh_core::prelude::*;

use crate::root::guide::{FocusStep, GuideCommand};

/// How long a groups column's focus rests on a group before its list is
/// shown, in the guide and in the player's channel list (#495, #556).
/// Rebuilding the list on every Up/Down made held or quick presses lag
/// behind the keys; the focus itself still moves on every step. Long
/// enough to span the gap between quick separate presses, not only a held
/// key's repeats.
pub(crate) const GROUP_REST: Duration = Duration::from_millis(300);

/// How long the hint card stays after a group was chosen.
const HINT: Duration = Duration::from_secs(6);

thread_local! {
    /// Bumped per hint shown: an older timer leaves a newer hint alone.
    static HINT_SHOWN: Cell<u64> = const { Cell::new(0) };
}

/// The list on screen as a schedule of rows.
pub(crate) fn view(owner: Owner) -> ListView {
    ListView::new(
        crate::wiring::runtime_owner::schedule(),
        crate::root::guide::list_rc(owner),
    )
}

/// The catalog channel on the focused row.
pub(crate) fn focused_channel(owner: Owner) -> Option<usize> {
    let row = crate::root::guide::focus_channel(owner);
    crate::root::guide::list_channel(owner, row)
}

/// The number catalog `channel` shows (the player card, History): its
/// place in the list on screen, as in the guide, else the catalog's.
pub(crate) fn number(owner: Owner, channel: usize) -> u32 {
    let catalog = crate::wiring::runtime_owner::schedule();
    crate::root::guide::facts(owner).map_or(0, |f| f.channel_number(channel, &*catalog))
}

/// [`number`] while channels show their numbers
/// (`guide.show_channel_numbers`), else none: what goes before a
/// channel's name on the lines that name it (`listing_labels::numbered`).
pub(crate) fn shown_number(owner: Owner, channel: usize) -> Option<u32> {
    numbers_shown(owner).then(|| number(owner, channel))
}

/// Channels show their numbers (`guide.show_channel_numbers`), observed.
pub(crate) fn numbers_shown(owner: Owner) -> bool {
    crate::wiring::settings_wiring::read(owner)
        .bool(keys::GUIDE_SHOW_CHANNEL_NUMBERS, &Target::Global)
}

/// Catalogs stay visible unless every enabled playlist is M3U; discovery
/// shelves follow enabled playlists with imported movies or shows.
pub fn rail(ui: nsh_core::prelude::Owner) -> Vec<RailItem> {
    let Some(surface) = crate::root::player::surface(ui) else {
        return Vec::new();
    };
    if surface != 0 {
        return PLAYER_WINDOW_RAIL.to_vec();
    }
    crate::root::shared::library_version(ui);
    rail_of(
        VodAvailability {
            shown: crate::root::shared::has_vod(ui),
            any: crate::root::shared::any_vod(ui),
            live_only: live_only(),
        },
        crate::wiring::capabilities::recordings_library(ui),
        crate::root::sports::offered(ui),
    )
}

/// A player window's rail: its guide is live TV only, and its Search plays
/// live TV only. Movies, Shows, Recordings and Settings are the main
/// window's.
const PLAYER_WINDOW_RAIL: [RailItem; 2] = [RailItem::Search, RailItem::Tv];

fn rail_untracked(owner: Owner) -> Vec<RailItem> {
    untracked(|| rail(owner))
}

/// Recordings only where the device shows the library
/// (`capabilities::recordings_library`).
fn rail_of(vod: VodAvailability, recordings: bool, sports: bool) -> Vec<RailItem> {
    let mut items = rail_items_with_sports(vod, sports);
    if !recordings {
        items.retain(|&item| item != RailItem::Recordings);
    }
    items
}

/// Whether every enabled playlist is M3U ([`iptv_presentation::browse::live_only`]),
/// as the library last loaded them (none while it loads). Callers that
/// follow it track `Library::version`.
pub fn live_only() -> bool {
    let playlists = crate::wiring::runtime_owner::runtime()
        .playlists()
        .unwrap_or_default();
    iptv_presentation::browse::live_only(playlists.iter().map(|p| (p.kind, p.policy.enabled)))
}

pub(crate) use crate::kit::listing_labels::browser_entry_name;
pub use crate::kit::listing_labels::entry_name;

/// The name of the list on screen.
pub fn list_name(ui: nsh_core::prelude::Owner) -> String {
    crate::root::shared::data_version(ui);
    let entry = crate::root::guide::list_entry(ui);
    entry_name(entry, &*crate::wiring::runtime_owner::schedule())
}

pub(crate) fn category_preferences(settings: &Settings) -> [bool; 3] {
    [
        keys::SHOW_FAVORITES,
        keys::SHOW_RECENT,
        keys::SHOW_ALL_CHANNELS,
    ]
    .map(|key| settings.bool(key, &Target::Global))
}

pub(crate) fn entries_in(owner: Owner, catalog: &dyn Schedule) -> VisibleEntries {
    entries_with(
        category_preferences(&crate::wiring::settings_wiring::read(owner)),
        catalog,
    )
}

/// The entries `visible` ([`category_preferences`]) leaves in `catalog`.
fn entries_with(mut visible: [bool; 3], catalog: &dyn Schedule) -> VisibleEntries {
    // The combined view has its own aggregate, All playlists.
    visible[ALL] |= catalog.all_channels_label() == GroupName::AllPlaylists;
    VisibleEntries::new(entry_count(catalog), visible)
}

pub(crate) fn visible_entries(owner: Owner) -> VisibleEntries {
    crate::root::shared::guide_data(owner);
    entries_in(owner, &*crate::wiring::runtime_owner::schedule())
}

/// Opens the existing guide on the game's sport, or on available sports at that time.
pub(crate) fn look_for_game(
    ui: Owner,
    event: iptv_core::sports::Event,
    snapshot: Option<&iptv_runtime::sports::SportsSnapshot>,
    now: i64,
) {
    let Some(store) = crate::root::guide::store(ui) else {
        return;
    };
    let Some(guide) = project_game_guide(event, snapshot, now) else {
        return;
    };
    let runtime = crate::wiring::runtime_owner::runtime();
    let schedule = runtime.schedule();
    let list = Rc::new(game_list(&runtime, &*schedule, &guide));
    let view = ListView::new(schedule, list.clone());
    batch(|| {
        store.command(GuideCommand::ReplaceList {
            list,
            game_guide: Some(guide),
            entry: ALL,
            owed: false,
            keep_scroll: false,
            row: Some(0),
            view,
        });
        store.command(GuideCommand::CloseColumns { clear_hint: true });
        forgo_preview(ui);
    });
}

fn project_game_guide(
    event: iptv_core::sports::Event,
    snapshot: Option<&iptv_runtime::sports::SportsSnapshot>,
    now: i64,
) -> Option<Rc<crate::stores::guide::GameGuide>> {
    use iptv_core::sports::Interval;
    let at = crate::kit::sports_words::look_for_game_at(&event, now)?;
    let runtime = crate::wiring::runtime_owner::runtime();
    let schedule = runtime.schedule();
    let window = Interval::new(at, at.saturating_add(1))?;
    let at_minute = crate::kit::clock::minute_of(&*schedule, at);
    let available = snapshot
        .map(|snapshot| snapshot.sports_guide_options(&event, window))
        .unwrap_or_default()
        .into_iter()
        .filter(|candidate| {
            candidate.option.airing.end() > now
                && runtime
                    .sports_guide_channel(&candidate.option, &*schedule)
                    .is_some_and(|row| {
                        !schedule.channel_hidden(row)
                            && same_airing(
                                &*schedule,
                                schedule.program_at(row, at_minute),
                                at,
                                candidate.option.airing,
                            )
                    })
        })
        .collect::<Vec<_>>();
    let sport_matches = available.iter().any(|candidate| candidate.same_sport);
    let notice = if available.is_empty() {
        Some(crate::kit::sports_words::game_guide_empty(at))
    } else if !sport_matches {
        Some(crate::kit::sports_words::game_guide_fallback(&event, at))
    } else {
        None
    };
    let options = available
        .into_iter()
        .filter(|candidate| !sport_matches || candidate.same_sport)
        .map(|candidate| candidate.option)
        .collect();
    Some(Rc::new(crate::stores::guide::GameGuide {
        title: crate::kit::sports_words::game_guide_title(&event, at),
        event,
        at,
        notice,
        options,
    }))
}

fn same_airing(
    schedule: &dyn Schedule,
    program: iptv_core::guide::Program,
    at: i64,
    airing: iptv_core::sports::Interval,
) -> bool {
    let start = iptv_core::guide::unix_of(schedule, program.start);
    let end = iptv_core::guide::unix_of(schedule, program.end);
    start <= at
        && at < end
        && start.abs_diff(airing.start()) < 60
        && end.abs_diff(airing.end()) < 60
}

fn game_list(
    runtime: &iptv_runtime::Runtime,
    schedule: &dyn Schedule,
    guide: &crate::stores::guide::GameGuide,
) -> ChannelList {
    let eligible: std::collections::BTreeSet<_> = guide
        .options
        .iter()
        .filter_map(|option| runtime.sports_guide_channel(option, schedule))
        .filter(|&row| !schedule.channel_hidden(row))
        .collect();
    ChannelList::new(
        ALL,
        schedule
            .playlist_order()
            .into_iter()
            .filter(|row| eligible.contains(row))
            .collect(),
    )
}

pub(crate) fn game_guide_option(
    ui: Owner,
    channel: usize,
    program: iptv_core::guide::Program,
) -> Option<iptv_core::sports::WatchOption> {
    let store = crate::root::guide::store(ui)?;
    let guide = untracked(|| store.facts().game_guide)?;
    let runtime = crate::wiring::runtime_owner::runtime();
    let schedule = runtime.schedule();
    if program.end <= store.focus_now_untracked() {
        return None;
    }
    guide
        .options
        .iter()
        .find(|option| {
            runtime.sports_guide_channel(option, &*schedule) == Some(channel)
                && same_airing(&*schedule, program, guide.at, option.airing)
        })
        .cloned()
}

/// Where a selection on a game-guide listing came from, with what that
/// entry point hands to the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GameListingEntry {
    /// OK or a tap on the focused listing in the guide.
    GuideOk(crate::guide::ProgramSelection),
    /// The program menu's archive action ("Play from the beginning").
    MenuArchive { playing_context: bool },
}

/// What [`select_game_listing`] did with a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GameListingRoute {
    /// Not a game-guide selection: the entry point handles it as usual.
    Ordinary,
    /// The game's own path took it.
    Watched,
    /// A game-guide selection with no game option for this listing.
    Refused,
}

/// One route for a selection while the guide is in game-guide mode: the
/// listing plays as the guide's game, through Sports, or is refused.
/// Which selections each entry point hands over stays explicit here.
pub(crate) fn select_game_listing(
    ui: Owner,
    entry: GameListingEntry,
    channel: usize,
    program: iptv_core::guide::Program,
) -> GameListingRoute {
    use crate::guide::ProgramSelection::{AlreadyLive, Live, Replay};
    if game_guide(ui).is_none() {
        return GameListingRoute::Ordinary;
    }
    let archive = match entry {
        GameListingEntry::GuideOk(Live | AlreadyLive) => None,
        GameListingEntry::GuideOk(Replay) => Some(program),
        GameListingEntry::GuideOk(_) => return GameListingRoute::Ordinary,
        GameListingEntry::MenuArchive {
            playing_context: false,
        } => Some(program),
        GameListingEntry::MenuArchive {
            playing_context: true,
        } => return GameListingRoute::Ordinary,
    };
    match game_guide_option(ui, channel, program) {
        Some(option) => {
            crate::root::sports_watch::watch_guide_listing(ui, option, channel, archive);
            GameListingRoute::Watched
        }
        None => GameListingRoute::Refused,
    }
}

fn game_guide(ui: Owner) -> Option<Rc<crate::stores::guide::GameGuide>> {
    let store = crate::root::guide::store(ui)?;
    untracked(|| store.facts().game_guide)
}

pub(crate) fn refresh_game_guide(
    ui: Owner,
    snapshot: &iptv_runtime::sports::SportsSnapshot,
    now: i64,
) {
    let Some(guide) = game_guide(ui) else {
        return;
    };
    let key = snapshot
        .links
        .canonical(&guide.event.key)
        .unwrap_or(&guide.event.key);
    let event = snapshot
        .events
        .iter()
        .find(|event| &event.key == key)
        .unwrap_or(&guide.event);
    if let Some(updated) = project_game_guide(event.clone(), Some(snapshot), now)
        && updated != guide
    {
        rebuild_in(ui, true, None, false, Some(updated));
    }
}

pub(crate) fn leave_game_guide(ui: Owner) {
    if game_guide(ui).is_some() {
        rebuild_in(ui, false, None, false, None);
        crate::root::guide::command(ui, GuideCommand::JumpToNow);
    }
}

pub(crate) fn back_from_game_guide(ui: Owner) -> bool {
    let Some(guide) = game_guide(ui) else {
        return false;
    };
    batch(|| {
        leave_game_guide(ui);
        crate::root::sports::return_from_game_guide(ui, guide.event.key.clone());
    });
    true
}

/// Builds the list of the selected entry. With `keep`, the focus stays on
/// its channel (the content changed under it); a newly selected list
/// starts where the core put the focus (its top).
pub fn rebuild(ui: nsh_core::prelude::Owner, keep: bool) {
    rebuild_in(ui, keep, None, false, game_guide(ui));
}

fn rebuild_in(
    ui: nsh_core::prelude::Owner,
    keep: bool,
    explicit_entry: Option<usize>,
    keep_scroll: bool,
    game_guide: Option<Rc<crate::stores::guide::GameGuide>>,
) {
    // A groups column step still owed (`navigate`): its list shows from the
    // top at now, as a step shown at once does, not at the place the list
    // on screen kept meanwhile.
    let owed = {
        let shown = crate::root::guide::list_entry_untracked(ui);
        crate::root::guide::focus_untracked(ui)
            .pending_preview(shown)
            .is_some()
    };
    let key = if keep && !owed {
        let v = view(ui);
        v.channel_key(crate::root::guide::focus_channel(ui))
    } else {
        None
    };
    let catalog = crate::wiring::runtime_owner::schedule();
    let player = keep_player_list(ui, &*catalog);
    let entries = entries_in(ui, &*catalog);
    let entry = explicit_entry.unwrap_or_else(|| {
        let group = crate::root::guide::focus(ui).group;
        entries.retain_selection(group, &*catalog, key.as_deref())
    });
    let list = if let Some(game) = &game_guide {
        game_list(&crate::wiring::runtime_owner::runtime(), &*catalog, game)
    } else {
        ChannelList::build(
            entry,
            &*catalog,
            &crate::guide::favorites::favorite_channels(),
            &crate::guide::favorites::recent_channels(),
        )
    };
    let list = Rc::new(list);
    let view = ListView::new(catalog, list.clone());
    let row = key.and_then(|k| view.find_channel(&k));
    batch(|| {
        crate::root::guide::command(
            ui,
            GuideCommand::ReplaceList {
                list,
                game_guide,
                entry,
                owed,
                keep_scroll: keep_scroll
                    && !owed
                    && entry == crate::root::guide::list_entry_untracked(ui),
                row,
                view: view.clone(),
            },
        );
        restore_player_list(ui, player, &view, entries);
    });
}

/// The favorites changed: the Favorites list follows if it is shown.
pub fn favorites_changed(ui: nsh_core::prelude::Owner) {
    let follows = |entry: usize| match Entry::at(entry) {
        Entry::Favorites | Entry::Recent => true,
        Entry::Group(group) => {
            crate::wiring::runtime_owner::schedule()
                .group_preferences(group)
                .favorites_only
        }
        _ => false,
    };
    // The list shown, and the one a groups column step still owes.
    let shown = crate::root::guide::list_entry_untracked(ui);
    if follows(shown) || follows(crate::root::guide::focus_untracked(ui).group) {
        rebuild_in(
            ui,
            true,
            None,
            !crate::root::chrome::keys_shown(ui),
            game_guide(ui),
        );
    }
}

/// What the guide shows, by content, to find again in a new catalog.
pub struct Kept {
    list: ListId,
    key: Option<String>,
    focus: Focus,
    player: Option<KeptPlayerList>,
}

/// Resolve old rows against the catalog that built the list, which the
/// runtime may have replaced already.
pub(crate) fn keep_in(ui: nsh_core::prelude::Owner, catalog: Rc<dyn Schedule>) -> Kept {
    let player = keep_player_list(ui, &*catalog);
    let mut kept = keep_list(
        crate::root::guide::focus_untracked(ui),
        crate::root::guide::list_rc_untracked(ui),
        catalog,
    );
    kept.player = player;
    kept
}

fn keep_list(focus: Focus, list: Rc<ChannelList>, catalog: Rc<dyn Schedule>) -> Kept {
    let view = ListView::new(catalog, list);
    // An owed step's place belongs to the list on screen, not to the group
    // it owes: that group is restored from its top.
    let owed = focus.pending_preview(view.list().entry()).is_some();
    Kept {
        list: ListId::of(focus.group, &**view.catalog()),
        key: (!owed).then(|| view.channel_key(focus.channel)).flatten(),
        focus,
        player: None,
    }
}

/// The viewer pressed something, or a channel was chosen for them (resume,
/// search): from here the focus follows that channel by identity.
pub(crate) fn claim_row(owner: Owner) {
    crate::root::guide::command(owner, GuideCommand::ClaimRow);
}

/// The combined guide fills one playlist at a time, in whatever order they
/// load. Forgets a row only the app's default put the focus on, so the guide
/// stays at its top instead of following whichever playlist came first.
/// Returns whether the swap leaves the focus on such a row again.
fn forget_default_row(kept: &mut Kept, catalog: &dyn Schedule, default_row: bool) -> bool {
    if catalog.all_channels_label() != GroupName::AllPlaylists {
        return false;
    }
    if default_row {
        kept.key = None;
    }
    // Nothing to follow (the first rows, or the channel is gone).
    kept.key
        .as_deref()
        .is_none_or(|key| catalog.find_channel(key).is_none())
}

/// After a catalog swap: the same list and channel by identity, at the new
/// catalog's now, with the same column focused. See [`forget_default_row`]
/// for the one row that is not followed.
pub(crate) fn restore(ui: nsh_core::prelude::Owner, mut kept: Kept, catalog: Rc<dyn Schedule>) {
    let player = kept.player.take();
    let (default_row, opening) = crate::root::guide::defaults(ui);
    let defaulted = forget_default_row(&mut kept, &*catalog, default_row);
    let now = crate::guide::clock::now_minute_in(&*catalog);
    let settings = crate::wiring::settings_wiring::read(ui);
    let entries = entries_with(category_preferences(&settings), &*catalog);
    let favorites = crate::guide::favorites::favorite_channels();

    let opened = opening == Opening::Pending
        && settings.choice(keys::PLAYLIST_OPENS, &Target::Global) == "favorites"
        && opening_list(&mut kept, &*catalog, &favorites, entries);
    // The combined guide fills one playlist at a time: until a row is
    // picked, each one that loads may bring the first favorites.
    let shown = catalog.all_channels_label() != GroupName::AllPlaylists
        && (0..catalog.channel_count()).any(|channel| !catalog.channel_hidden(channel));
    let game =
        crate::root::guide::store(ui).and_then(|store| untracked(|| store.facts().game_guide));
    let (mut focus, list) = if let Some(game) = game {
        let runtime = crate::wiring::runtime_owner::runtime();
        let list = Rc::new(game_list(&runtime, &*catalog, &game));
        let view = ListView::new(catalog.clone(), list.clone());
        let cursor = crate::kit::clock::minute_of(&*catalog, game.at);
        let row = kept.key.and_then(|key| view.find_channel(&key));
        let mut focus = Focus::at(now);
        focus.visible = kept.focus.visible;
        focus.channel = row.unwrap_or_default();
        focus.cursor = cursor;
        focus.window = iptv_presentation::guide::home_window(cursor);
        (focus, list)
    } else {
        restored_list(
            kept,
            catalog.clone(),
            &favorites,
            &crate::guide::favorites::recent_channels(),
            now,
            entries,
        )
    };
    focus.retain_rail(&rail_untracked(ui));
    let view = ListView::new(catalog, list.clone());
    let next_default_row = defaulted && view.channel_count() > 0;
    batch(|| {
        crate::root::guide::command(
            ui,
            GuideCommand::RestoreCatalog {
                list,
                focus,
                default_row: next_default_row,
                opening: opening.after_catalog(opened, shown),
            },
        );
        restore_player_list(ui, player, &view, entries);
    });
}

/// While the startup list is pending ([`Opening`]) and **The guide opens
/// on** says Favorites (`channels.playlist_opens`): Favorites, from the
/// top, when it is offered and the playlists have favorites to list.
/// Otherwise the list stays the usual one, All channels. Whether it moved
/// the guide to Favorites.
fn opening_list(
    kept: &mut Kept,
    catalog: &dyn Schedule,
    favorites: &[usize],
    entries: VisibleEntries,
) -> bool {
    if entries.position(FAVORITES).is_none() {
        return false;
    }
    // Built as the guide would list them: hidden favorites do not count.
    if ChannelList::build(FAVORITES, catalog, favorites, &[]).is_empty() {
        return false;
    }
    if kept.list.find(catalog) != FAVORITES {
        kept.list = ListId::of(FAVORITES, catalog);
        kept.key = None;
    }
    true
}

fn restored_list(
    kept: Kept,
    catalog: Rc<dyn Schedule>,
    favorites: &[usize],
    recent: &[usize],
    now: i32,
    entries: VisibleEntries,
) -> (Focus, Rc<ChannelList>) {
    let mut focus = Focus::at(now);
    focus.visible = kept.focus.visible;
    focus.pane = kept.focus.pane;
    focus.rail = kept.focus.rail;
    let entry = kept.list.find(&*catalog);
    focus.group = entries.retain_selection(entry, &*catalog, kept.key.as_deref());
    let mut list = ChannelList::build(focus.group, &*catalog, favorites, recent);
    // A refreshed catalog can redirect a hidden aggregate to the channel's
    // group. Keep the aggregate if that group filters out the focused row.
    if entry == ALL
        && focus.group != ALL
        && let Some(channel) = kept
            .key
            .as_deref()
            .and_then(|key| catalog.find_channel(key))
        && !catalog.channel_hidden(channel)
        && list.row_of(channel).is_none()
    {
        focus.group = ALL;
        list = ChannelList::build(ALL, &*catalog, favorites, recent);
    }
    let list = Rc::new(list);
    let view = ListView::new(catalog, list.clone());
    let row = kept.key.and_then(|key| view.find_channel(&key));
    focus.restore(row, &view);
    (focus, list)
}

struct KeptPlayerList {
    state: PlayerList,
    entry: ListId,
    key: Option<String>,
}

fn keep_player_list(
    ui: nsh_core::prelude::Owner,
    catalog: &dyn Schedule,
) -> Option<KeptPlayerList> {
    let state = crate::root::channels_list::state_untracked(ui)?;
    let key = crate::root::guide::list_channel_untracked(ui, state.row)
        .and_then(|channel| catalog.channel_key(channel));
    Some(KeptPlayerList {
        state,
        entry: ListId::of(state.entry, catalog),
        key,
    })
}

// A missing group falls back to All channels. A missing channel starts at the
// first row of the restored list, or has no selectable row when it is empty.
fn restore_player_list(
    owner: Owner,
    kept: Option<KeptPlayerList>,
    view: &ListView,
    entries: VisibleEntries,
) {
    if let Some(kept) = kept {
        let mut state = kept.state;
        let entry = kept.entry.find(&**view.catalog());
        state.entry = if entries.position(entry).is_some() {
            entry
        } else {
            view.list().entry()
        };
        state.row = kept
            .key
            .and_then(|key| view.find_channel(&key))
            .unwrap_or(0);
        crate::root::channels_list::set_state(owner, Some(state));
    }
}

/// The row of catalog `channel`, selecting the channel's own group first
/// when the list on screen does not have it.
fn listed(ui: nsh_core::prelude::Owner, channel: usize) -> usize {
    settle(ui);
    if let Some(row) = crate::root::guide::list_rc_untracked(ui).row_of(channel) {
        return row;
    }
    let catalog = crate::wiring::runtime_owner::schedule();
    let entry = group_of(&*catalog, channel).map_or(ALL, |g| Entry::Group(g).index());
    // A direct selection (for example from Search) can reach an ungrouped
    // channel through the aggregate even when its category tab is hidden.
    rebuild_in(ui, false, Some(entry), false, None);
    crate::root::guide::list_rc_untracked(ui)
        .row_of(channel)
        .unwrap_or(0)
}

/// Shows what plays on catalog `channel` (a zap, a resumed or previous
/// channel): its row, its live program, the default window.
pub fn show_channel(ui: nsh_core::prelude::Owner, channel: usize) {
    claim_row(ui);
    let row = listed(ui, channel);
    let view = view(ui);
    crate::root::guide::command(ui, GuideCommand::ShowChannel { row, view });
}

/// The channel resumed at startup (`player::source_ready`,
/// `resume::adopt`), once it plays: shown in the list the core puts it in
/// ([`resume_entry`]), so Back from full screen lands on it; else where
/// [`show_channel`] shows any channel. Decided once: later favorite
/// edits and the viewer's own choices are left alone.
pub fn show_resumed(ui: nsh_core::prelude::Owner, channel: usize, group: Option<&str>) {
    if !into_resume_list(ui, channel, group) {
        show_channel(ui, channel);
    }
}

/// The combined playlists' resumed channel, once it plays: as
/// [`show_resumed`], except that its usual place keeps the focus where it
/// was.
pub fn resumed(ui: nsh_core::prelude::Owner, channel: usize, group: Option<&str>) {
    into_resume_list(ui, channel, group);
}

/// Selects the list the core puts a resumed `channel` in and focuses the
/// channel when that list has its row. False when the core leaves the
/// usual place.
fn into_resume_list(ui: nsh_core::prelude::Owner, channel: usize, group: Option<&str>) -> bool {
    let catalog = crate::wiring::runtime_owner::schedule();
    let entries = entries_in(ui, &*catalog);
    let opening = crate::root::guide::settle_opening(ui, channel);
    let favorites = crate::guide::favorites::favorite_channels();
    let (entry, explicit_entry) = if let Some(entry) = resume_entry(
        channel,
        &*catalog,
        &favorites,
        entries.position(FAVORITES).is_some(),
        group,
    ) {
        (entry, None)
    } else {
        let Some(aggregate) = opening else {
            return false;
        };
        // When Favorites lacked the resumed channel, prefer the aggregate.
        // With its tab hidden, use the channel's group if it has a row there.
        let entry = if entries.position(aggregate).is_some() {
            aggregate
        } else {
            group_of(&*catalog, channel)
                .map(|group| Entry::Group(group).index())
                .filter(|&entry| {
                    ChannelList::build(entry, &*catalog, &favorites, &[])
                        .row_of(channel)
                        .is_some()
                })
                .unwrap_or(aggregate)
        };
        // A hidden aggregate is still a valid list, as in [`listed`].
        (entry, Some(entry))
    };
    // The app chooses the list: a groups column step still owed is dropped.
    forgo_preview(ui);
    if crate::root::guide::focus_untracked(ui).group != entry {
        crate::root::guide::command(ui, GuideCommand::SelectGroup(entry));
        rebuild_in(ui, false, explicit_entry, false, None);
    }
    if crate::root::guide::list_rc_untracked(ui)
        .row_of(channel)
        .is_some()
    {
        show_channel(ui, channel);
    }
    true
}

/// Focuses catalog `channel`'s program at `minute` where it is (a search
/// result, a closed menu).
pub fn tap(ui: nsh_core::prelude::Owner, channel: usize, minute: i32) {
    claim_row(ui);
    let row = listed(ui, channel);
    let view = view(ui);
    crate::root::guide::command(ui, GuideCommand::Tap { row, minute, view });
}

/// Runs a focus step with the columns and the list on screen, after
/// showing the list the groups column's focus is owed ([`settle`]).
fn step(ui: nsh_core::prelude::Owner, step: FocusStep) -> Outcome {
    settle(ui);
    step_on(ui, &rail_untracked(ui), step)
}

/// [`step`] on the list on screen as it is, owed or not.
fn step_on(owner: Owner, rail: &[RailItem], step: FocusStep) -> Outcome {
    let view = view(owner);
    let cols = Columns {
        entries: entries_in(owner, &**view.catalog()),
        rail,
        // Always: `guide.back_returns_to_now` is retired (#281).
        back_to_now: true,
    };
    crate::root::guide::step_focus(owner, &cols, &view, step)
}

/// Reconcile the selected category in each window when visibility changes.
pub(crate) fn bind_categories(ui: nsh_core::prelude::Owner) {
    let categories =
        computed(move || category_preferences(&crate::wiring::settings_wiring::read(ui)));
    effect(move || {
        categories.get();
        untracked(|| {
            let catalog = crate::wiring::runtime_owner::schedule();
            // The real catalog's restore chooses the initial category.
            if catalog.channel_count() == 0 {
                return;
            }
            let entries = entries_in(ui, &*catalog);
            let invalid = |entry| entries.retain(entry) != entry;
            if invalid(crate::root::guide::focus(ui).group)
                || crate::root::channels_list::state(ui).is_some_and(|list| invalid(list.entry))
            {
                rebuild(ui, true);
            }
        });
    });
}

/// Keep preview focus on a visible, playing surface across stop/layout changes.
pub fn bind(ui: nsh_core::prelude::Owner) {
    bind_categories(ui);
    effect(move || {
        let available = crate::root::player::can_return(ui)
            && matches!(
                crate::root::chrome::mode(ui),
                crate::ViewMode::Guide | crate::ViewMode::Fullscreen
            );
        if crate::root::guide::focus_pane(ui) == Pane::Preview && !available {
            let view = view(ui);
            crate::root::guide::command(ui, GuideCommand::DropPreviewFocus(view));
        }
    });
}

/// A direction on the guide screen.
pub fn navigate(ui: nsh_core::prelude::Owner, m: Move) {
    if m == Move::Up
        && matches!(
            nsh_core::prelude::idiom(),
            nsh_core::platform::Idiom::Tv | nsh_core::platform::Idiom::Desktop
        )
        && crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Guide
    {
        let moved = crate::root::guide::focus_preview(
            ui,
            nsh_core::prelude::untracked(|| crate::root::player::can_return(ui)),
        );
        if moved {
            return;
        }
    }
    // Up and Down over the groups move the focus at once; the list of the
    // group it rests on shows after GROUP_REST (#556).
    let over_groups = matches!(m, Move::Up | Move::Down)
        && crate::root::guide::focus_untracked(ui).pane == Pane::Groups;
    if over_groups {
        let rail = rail_untracked(ui);
        let before = crate::root::guide::focus_untracked(ui);
        let o = step_on(ui, &rail, FocusStep::Navigate(m));
        if o != Outcome::Preview {
            follow(ui, o);
            return;
        }
        // The list on screen keeps its place until the owed one shows
        // (`rebuild_in` puts that one at its top).
        crate::root::guide::command(
            ui,
            GuideCommand::RestorePlace {
                channel: before.channel,
                cursor: before.cursor,
                window: before.window,
            },
        );
        // A later step restarts the wait; a closed window owes nothing.
        let generation = crate::root::guide::bump_preview_wait(ui);
        drop(set_timeout(GROUP_REST, move || {
            if crate::root::guide::preview_wait_matches(ui, generation) {
                settle(ui);
            }
        }));
        return;
    }
    let o = step(ui, FocusStep::Navigate(m));
    follow(ui, o);
}

/// A tap or click in the guide acts on the list on screen: a groups
/// column step's owed preview is dropped, and the focus's group is the
/// list shown again.
pub(crate) fn forgo_preview(owner: Owner) {
    crate::root::guide::command(owner, GuideCommand::ForgoPreview);
}

/// Shows the list the groups column's focus is owed (a step's deferred
/// preview, [`Focus::pending_preview`]), so that any other input acts on
/// the group the focus is on.
pub(crate) fn settle(ui: nsh_core::prelude::Owner) {
    let shown = crate::root::guide::list_entry_untracked(ui);
    if crate::root::guide::focus_untracked(ui)
        .pending_preview(shown)
        .is_some()
    {
        rebuild(ui, false);
    }
}

/// OK on the guide screen.
pub fn ok(ui: nsh_core::prelude::Owner) {
    let focus = crate::root::guide::focus_untracked(ui);
    if focus.pane == Pane::Groups && toggle_playlist(focus.group) {
        return;
    }

    let o = step(ui, FocusStep::Ok);
    follow(ui, o);
}

/// Back on the guide screen; `false` where Back leaves the app.
pub fn back(ui: nsh_core::prelude::Owner) -> bool {
    if back_from_game_guide(ui) {
        return true;
    }
    let o = step(ui, FocusStep::Back);
    follow(ui, o);
    o != Outcome::Leave
}

/// Shows the groups column (the Groups key or the guide's corner Back control).
pub fn open_groups(owner: Owner) {
    if game_guide(owner).is_some() {
        rebuild_in(owner, false, None, false, None);
    }
    crate::root::guide::command(owner, GuideCommand::OpenGroups);
}

/// Opens the rail with its names (an iPad's ‹ in the groups column).
pub fn open_rail(ui: nsh_core::prelude::Owner, destination: Option<RailItem>) {
    step(ui, FocusStep::OpenRail(destination));
}

/// A tap on a groups column entry.
pub fn tap_entry(ui: nsh_core::prelude::Owner, entry: usize) {
    let o = tap_list(ui, FocusStep::TapEntry(entry));
    // A parent previews its source before changing section visibility.
    if o != Outcome::None {
        toggle_playlist(entry);
    }
}

/// Activates a group from the desktop's pointer. Playlist section
/// headings fold or unfold, as they do on Enter.
pub fn activate_entry(ui: nsh_core::prelude::Owner, entry: usize) {
    tap_list(ui, FocusStep::TapEntry(entry));
    ok(ui);
}

/// The player's channel list chose groups column `entry`: the guide shows
/// its list as its own groups column would (focus at the top, now).
pub fn preview(ui: nsh_core::prelude::Owner, entry: usize) {
    let changed = step(ui, FocusStep::PreviewList(entry));
    if changed == Outcome::Preview {
        rebuild(ui, false);
    }
}

/// A tap on a rail item.
pub fn tap_rail(ui: nsh_core::prelude::Owner, index: usize) {
    tap_list(ui, FocusStep::TapRail(index));
}

/// A tap or click acts on the list on screen, so a groups column step's
/// owed preview is dropped before the step, which would otherwise show it
/// first (`step` settles). The one place that orders the three.
fn tap_list(ui: nsh_core::prelude::Owner, focus_step: FocusStep) -> Outcome {
    forgo_preview(ui);
    let outcome = step(ui, focus_step);
    follow(ui, outcome);
    outcome
}

fn follow(ui: nsh_core::prelude::Owner, outcome: Outcome) {
    match outcome {
        Outcome::Preview => {
            rebuild_in(ui, false, None, false, None);
        }
        Outcome::Committed if crate::root::guide::focus_untracked(ui).hint => arm_hint(ui),
        Outcome::Watch => crate::root::live_tune::watch_focused(ui),
        Outcome::ReturnToPlayer
            if nsh_core::prelude::untracked(|| crate::root::player::can_return(ui)) =>
        {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::EnterFullscreen,
                ),
            );
            crate::root::panels::show_playing(ui);
        }
        Outcome::Open(item) => open(ui, item),
        _ => {}
    }
}

pub(crate) fn open(ui: nsh_core::prelude::Owner, item: RailItem) {
    match item {
        RailItem::Search => crate::root::search::open(ui),
        RailItem::Sports => crate::root::sports::open(ui),
        RailItem::Continue | RailItem::Recent => crate::root::vod::open_shelf(
            ui,
            if item == RailItem::Continue {
                Shelf::ContinueWatching
            } else {
                Shelf::RecentlyAdded
            },
        ),
        RailItem::Movies | RailItem::Shows => crate::root::vod::open(
            ui,
            if item == RailItem::Movies {
                VodKind::Movie
            } else {
                VodKind::Series
            },
        ),
        RailItem::Recordings => crate::root::recordings::open(ui),
        RailItem::Settings => crate::root::settings_screen::open(ui),
        other => log::info!("iptv rail: {other:?} not implemented yet"),
    }
}

/// Hides the hint card after a while, unless a newer one shows by then.
fn arm_hint(ui: nsh_core::prelude::Owner) {
    let shown = HINT_SHOWN.with(|h| {
        h.set(h.get() + 1);
        h.get()
    });
    let _task = set_timeout(HINT, move || {
        if HINT_SHOWN.with(Cell::get) == shown && crate::root::guide::focus_untracked(ui).hint {
            crate::root::guide::command(ui, GuideCommand::ClearHint);
        }
    });
}

/// Whether the rail and groups show beside the guide.
pub fn columns_shown(owner: Owner) -> bool {
    crate::root::guide::focus(owner).columns_shown()
}

fn toggle_playlist(entry: usize) -> bool {
    match Entry::at(entry) {
        Entry::Group(group) => {
            crate::wiring::data::toggle_playlist(&crate::wiring::runtime_owner::runtime(), group)
        }
        _ => false,
    }
}

#[cfg(test)]
mod airing_tests {
    use super::*;
    use iptv_core::guide::{Program, SyntheticSchedule, unix_of};
    use iptv_core::sports::Interval;

    /// The guide stores a listing's start and end floored to the minute, so a
    /// program is the airing only when each exact time falls in that minute.
    #[test]
    fn a_program_is_the_airing_only_when_the_guide_minute_holds_both_ends() {
        let schedule = SyntheticSchedule;
        let program = Program {
            start: 600,
            end: 660,
        };
        let (from, to) = (unix_of(&schedule, 600), unix_of(&schedule, 660));
        for (start_shift, end_shift, same) in [
            (0, 0, true),
            (59, 59, true),
            (-1, 0, false),
            (0, -1, false),
            (60, 0, false),
            (0, 60, false),
        ] {
            let airing = Interval::new(from + start_shift, to + end_shift).unwrap();
            assert_eq!(
                same_airing(&schedule, program, from, airing),
                same,
                "start {start_shift:+} s, end {end_shift:+} s"
            );
        }
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use iptv_guide::{EpgSchedule, GuideChannel, Organization};
    use iptv_presentation::lists::{FAVORITES, FIRST_GROUP, RECENT};

    fn catalog(groups: &[(&str, &[&str])]) -> EpgSchedule {
        EpgSchedule::new(
            groups
                .iter()
                .map(|(group, keys)| {
                    (
                        (*group).to_owned(),
                        keys.iter()
                            .map(|key| GuideChannel {
                                key: (*key).into(),
                                name: format!("Generated {key}"),
                                number: 1,
                                catchup_days: 0,
                            })
                            .collect(),
                    )
                })
                .collect(),
            iptv_epg::GuideStore::default(),
            1_800_000_000,
        )
    }

    fn keys(catalog: Rc<dyn Schedule>, list: Rc<ChannelList>) -> Vec<String> {
        let view = ListView::new(catalog, list);
        (0..view.channel_count())
            .map(|row| view.channel_key(row).unwrap())
            .collect()
    }

    #[test]
    fn rail_reads_share_destinations_but_only_the_tracked_read_subscribes() {
        use crate::stores::fakes::playback_controllers_tests::{record_effect, with_fixture};
        use crate::stores::shared::SharedCommand;
        use crate::stores::window::FixtureStores;
        use nsh_core::element::create_root;

        with_fixture(|fixture| {
            let owner = fixture.owner;
            let (missing, ()) = owner.run(|| {
                create_root(|| {
                    FixtureStores::default().provide();
                })
            });
            assert!(rail(missing).is_empty());
            assert!(rail_untracked(missing).is_empty());
            missing.dispose();

            let (auxiliary, ()) = owner.run(|| {
                create_root(|| {
                    let (player, _) = crate::root::player::build_secondary_player_store(owner, 1);
                    FixtureStores::default().with(player).provide();
                })
            });
            assert_eq!(rail(auxiliary), [RailItem::Search, RailItem::Tv]);
            assert_eq!(rail_untracked(auxiliary), [RailItem::Search, RailItem::Tv]);
            auxiliary.dispose();

            let tracked = record_effect(owner, move || rail(owner));
            let snapshot = record_effect(owner, move || rail_untracked(owner));
            let initial = tracked.borrow()[0].clone();
            assert_eq!(snapshot.borrow().as_slice(), std::slice::from_ref(&initial));
            assert!(!initial.contains(&RailItem::Continue));

            fixture.shared.apply(SharedCommand::BumpLibraryVersion);
            assert_eq!(tracked.borrow().len(), 2);
            assert_eq!(tracked.borrow()[1], initial);
            fixture.shared.apply(SharedCommand::SetVod {
                has_vod: true,
                any_vod: true,
            });
            let updated = rail_untracked(owner);
            assert!(updated.contains(&RailItem::Continue));
            assert!(updated.contains(&RailItem::Recent));
            assert_eq!(tracked.borrow().last(), Some(&updated));
            assert_eq!(snapshot.borrow().as_slice(), [initial]);
            fixture.dispose();
        });
    }

    #[test]
    fn popup_list_restores_group_and_channel_identity_after_reorder_and_hide() {
        let before: Rc<dyn Schedule> =
            Rc::new(catalog(&[("News", &["a", "b"]), ("Sport", &["c"])]));
        let mut focus = Focus::at(0);
        focus.group = FIRST_GROUP;
        focus.channel = 1;
        let list = Rc::new(ChannelList::build(focus.group, &*before, &[], &[]));
        let kept = keep_list(focus, list, before);
        // Both catalog row indices and the group's position change. The
        // remaining focused channel is retained; a hidden member disappears.
        let after = catalog(&[("Sport", &["c"]), ("News", &["b", "a"])]);
        after.set_organization(Organization {
            channels: vec![("a".into(), "Generated a".into(), true)],
            ..Default::default()
        });
        let after: Rc<dyn Schedule> = Rc::new(after);
        let (focus, list) = restored_list(
            kept,
            after.clone(),
            &[],
            &[],
            60,
            VisibleEntries::all(entry_count(&*after)),
        );
        assert_eq!(focus.group, FIRST_GROUP + 1);
        assert_eq!(focus.now, 60);
        assert_eq!(keys(after.clone(), list.clone()), ["b"]);
        let view = ListView::new(after, list);
        assert_eq!(view.channel_key(focus.channel).as_deref(), Some("b"));
    }

    #[test]
    fn a_catalog_swap_during_a_group_step_shows_the_owed_group_from_its_top() {
        let before: Rc<dyn Schedule> =
            Rc::new(catalog(&[("News", &["a", "b"]), ("Sport", &["c"])]));
        // News shows with "b" focused; a step to All channels is owed.
        let list = Rc::new(ChannelList::build(FIRST_GROUP, &*before, &[], &[]));
        let mut focus = Focus::at(0);
        focus.pane = iptv_presentation::guide::Pane::Groups;
        focus.group = ALL;
        focus.channel = 1;
        let kept = keep_list(focus, list, before.clone());
        let (focus, list) = restored_list(
            kept,
            before.clone(),
            &[],
            &[],
            0,
            VisibleEntries::all(entry_count(&*before)),
        );
        assert_eq!(focus.group, ALL);
        // All channels from its top, not at News's "b" (which it also lists).
        let view = ListView::new(before, list);
        assert_eq!(view.channel_key(focus.channel).as_deref(), Some("a"));
    }

    #[test]
    fn popup_dynamic_lists_follow_edits_without_changing_selected_content() {
        let catalog: Rc<dyn Schedule> = Rc::new(catalog(&[("Generated", &["a", "b", "c"])]));
        for (entry, changed) in [(FAVORITES, vec![2, 1]), (RECENT, vec![2, 0, 1])] {
            let mut focus = Focus::at(0);
            focus.group = entry;
            focus.channel = 1;
            let list = Rc::new(ChannelList::build(entry, &*catalog, &[0, 1], &[0, 1]));
            let kept = keep_list(focus, list, catalog.clone());
            let (focus, list) = restored_list(
                kept,
                catalog.clone(),
                &changed,
                &changed,
                0,
                VisibleEntries::all(entry_count(&*catalog)),
            );
            let view = ListView::new(catalog.clone(), list.clone());
            assert_eq!(view.channel_key(focus.channel).as_deref(), Some("b"));
            assert_eq!(
                keys(catalog.clone(), list.clone())
                    .first()
                    .map(String::as_str),
                Some("c")
            );
            // Removing the focused item must remove its stale list row too.
            let kept = keep_list(focus, list, catalog.clone());
            let (_, list) = restored_list(
                kept,
                catalog.clone(),
                &[2],
                &[2],
                0,
                VisibleEntries::all(entry_count(&*catalog)),
            );
            assert_eq!(keys(catalog.clone(), list), ["c"]);
        }
    }

    #[test]
    fn preview_bookmark_restores_search_and_channel_by_identity() {
        let before: Rc<dyn Schedule> = Rc::new(catalog(&[("Generated", &["a", "b"])]));
        let mut focus = Focus::at(0);
        focus.pane = Pane::Rail;
        focus.rail = RailItem::Search;
        focus.channel = 1;
        let list = Rc::new(ChannelList::build(focus.group, &*before, &[0, 1], &[]));
        let key = ListView::new(before.clone(), list.clone()).channel_key(focus.channel);
        assert!(focus.focus_preview(true));
        let kept = keep_list(focus, list, before);
        let after: Rc<dyn Schedule> = Rc::new(catalog(&[("Generated", &["b", "a"])]));
        let (mut restored, list) = restored_list(
            kept,
            after.clone(),
            &[0, 1],
            &[],
            60,
            VisibleEntries::all(entry_count(&*after)),
        );
        assert_eq!(restored.pane, Pane::Preview);
        assert_eq!(restored.layout_pane(), Pane::Rail);
        assert_eq!(
            ListView::new(after, list).channel_key(restored.channel),
            key
        );
        restored.retain_preview(false);
        assert_eq!(restored.pane, Pane::Rail, "Stop after a catalog refresh");
        assert_eq!(restored.rail, RailItem::Search);
    }

    #[test]
    fn a_catalog_bookmark_retains_rail_action_identity_as_vod_rows_change() {
        for item in [RailItem::Recordings, RailItem::Settings, RailItem::Movies] {
            let before: Rc<dyn Schedule> = Rc::new(catalog(&[("Generated", &["a", "b"])]));
            let mut focus = Focus::at(0);
            focus.pane = Pane::Rail;
            focus.rail = item;
            focus.channel = 1;
            let list = Rc::new(ChannelList::build(focus.group, &*before, &[], &[]));
            let kept = keep_list(focus, list, before);
            let after: Rc<dyn Schedule> = Rc::new(catalog(&[("Generated", &["b", "a"])]));
            let (mut restored, list) = restored_list(
                kept,
                after.clone(),
                &[],
                &[],
                60,
                VisibleEntries::all(entry_count(&*after)),
            );
            assert_eq!(
                restored.rail, item,
                "bookmark stores the action, not its old position"
            );
            restored.retain_rail(&iptv_presentation::browse::rail_items(VodAvailability {
                shown: true,
                any: true,
                live_only: false,
            }));
            assert_eq!(restored.rail, item);
            restored.retain_rail(&iptv_presentation::browse::rail_items(
                VodAvailability::default(),
            ));
            assert_eq!(restored.rail, item, "catalogs remain available without VOD");
            assert_eq!(restored.pane, Pane::Rail);
            assert_eq!(
                ListView::new(after, list)
                    .channel_key(restored.channel)
                    .as_deref(),
                Some("b")
            );
        }
    }
}
