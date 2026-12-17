//! Feature store for context menus (program, channel, group, playlist order)
//! and the program description popover (`shell/menu_view.rs`).

use std::rc::Rc;

use iptv_core::guide::{Airing, GroupName, Program, Schedule};
use iptv_core::organization::{
    Block, BlockKind, BlockReading, BlockToggle, GroupPreference, GroupPreferences,
};
use iptv_core::parental::Target as ParentalTarget;
use iptv_library::{ChannelScope, OrganizationScope as Kind};
use iptv_nav::Action;
use iptv_presentation::lists::{Entry, ListId};
use iptv_presentation::menu::{
    GroupMenuEntry, GroupMenuKind, Heading, Menu, MenuItem, Origin, Row, SportsItem, Target,
    channel_menu, group_offset_menu, group_options, program_menu, still_on_program,
};
use iptv_presentation::organization::{Mode, Scope};
use iptv_presentation::sports::{Panel, PanelLine, PanelOutcome, PanelRows, PanelTag};
use iptv_runtime::data::Playlist;
use iptv_runtime::model::SourceId;
use iptv_search::ChannelId;
use nsh_core::prelude::*;

use crate::kit::i18n::{group_label, tr, trf};
use crate::kit::listing_labels::history_channel;
use crate::kit::organization_words::sort_label;
use crate::kit::ui_kit::FocusScroll;
use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort, guard_playlist_action};
use crate::stores::surfaces::SurfacesStore;

/// Key identifying a row in the menu's virtual list for stable recycling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MenuRowKey {
    Action(MenuItem),
    Heading(Heading),
    Info(u16),
}

/// Projected row rendered by `shell/menu_view.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuRowView {
    pub(crate) key: MenuRowKey,
    pub(crate) item: Option<MenuItem>,
    pub(crate) is_heading: bool,
    pub(crate) enabled: bool,
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) wraps: bool,
    pub(crate) playlist_checked: Option<bool>,
    /// A line of facts rather than an action or a section heading.
    pub(crate) info: bool,
    /// A channel number or a team's initials, in a well before the title.
    pub(crate) well: Option<String>,
    /// How sure the app is about a channel.
    pub(crate) tag: Option<PanelTag>,
}

/// Projected panel state rendered by `shell/menu_view.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuPanelView {
    pub(crate) open: bool,
    pub(crate) fixed_heading: Option<String>,
    pub(crate) matchup: Option<iptv_presentation::sports::MatchupLabels>,
    /// A smaller line above the heading (a game's league).
    pub(crate) kicker: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) score: Option<String>,
    pub(crate) focus: Option<usize>,
    pub(crate) channel_page: usize,
    pub(crate) rows: Vec<MenuRowView>,
    /// What OK does on the focused row, shown with a remote.
    pub(crate) hint: Option<String>,
    /// A visible Back for touch and pointer.
    pub(crate) back: bool,
}

pub(crate) struct MenuActivation(bool);

impl MenuActivation {
    pub(crate) const SELECT: Self = Self(false);
    pub(crate) const CONTEXT: Self = Self(true);
}

/// A panel row's text, found by the row it belongs to.
fn panel_line<'a>(rows: &'a PanelRows, row: &Row) -> Option<&'a PanelLine> {
    rows.rows
        .iter()
        .find(|(candidate, _)| match (candidate, row) {
            (Row::Action { item: a, .. }, Row::Action { item: b, .. }) => a == b,
            _ => candidate == row,
        })
        .map(|(_, line)| line)
}

/// Rows of a Sports panel, or none once its subject is gone.
pub(crate) type SportsRowsReader = Rc<dyn Fn(&Panel) -> Option<PanelRows>>;
/// Acts on a Sports panel's row.
pub(crate) type SportsChooser = Rc<dyn Fn(&Panel, SportsItem) -> PanelOutcome>;

/// Projected program description popover rendered by `shell/menu_view.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DescriptionView {
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) body: String,
    pub(crate) can_record: bool,
}

/// Recording queries/commands used by [`MenuStore`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum MenuRecordingAction {
    Remember(Origin),
    RecordOrigin(Origin),
    RecordDetails(Origin),
    PerformChannel(Origin, MenuItem),
}

/// Organization commands used by [`MenuStore`].
#[derive(Clone, Debug)]
pub(crate) enum MenuOrgAction {
    SetBlock {
        source: SourceId,
        kind: BlockKind,
        id: String,
        blocked: bool,
    },
    OpenContextReorder {
        scope: Scope,
        focus: Option<String>,
        list: ListId,
    },
    OpenMode {
        source: SourceId,
        kind: Kind,
        focus: Option<String>,
        mode: Mode,
    },
    OpenSort {
        source: SourceId,
        kind: Kind,
        list: Option<ListId>,
    },
    OpenGroupReorder {
        source: SourceId,
        focus: Option<String>,
        list: ListId,
    },
    OpenGroups {
        source: SourceId,
        focus: Option<String>,
    },
    RenameGroup {
        source: SourceId,
        incarnation: String,
        id: String,
    },
    RenameChannel {
        channel: ChannelId,
        name: String,
    },
    OpenPlaylistReorder(Option<SourceId>),
}

/// Narrow runtime and host port for [`MenuStore`].
pub(crate) trait MenuPort {
    fn schedule(&self) -> Rc<dyn Schedule>;
    fn playlists(&self) -> Vec<Playlist>;
    fn combined_active(&self) -> bool;
    fn combined_owner(&self, key: &str) -> Option<(SourceId, String)>;
    fn visible_favorite_count(&self) -> usize;
    fn missing_favorites_empty(&self) -> bool;
    fn playlists_by_hand(&self) -> bool;
    fn playlist_sort_choice(&self) -> &'static str;
    fn player_popups_supported(&self) -> bool;
    fn external_player_supported(&self) -> bool;
    fn external_player_available(&self) -> bool;
    fn toggle_favorite(&self, channel: usize);
    fn hide_channel(&self, source: SourceId, id: String) -> BoxFuture<Result<(), ()>>;
    fn hide_group(&self, source: SourceId, id: String) -> BoxFuture<Result<(), ()>>;
    fn set_group_preference(
        &self,
        source: SourceId,
        id: String,
        preference: GroupPreference,
    ) -> BoxFuture<Result<(), ()>>;
    fn reset_group_name(
        &self,
        source: SourceId,
        incarnation: String,
        id: String,
    ) -> BoxFuture<Result<(), ()>>;
    fn reset_channel_name(
        &self,
        source: SourceId,
        incarnation: String,
        id: String,
    ) -> BoxFuture<Result<(), ()>>;
    fn organization_changed(&self, source: SourceId);
    fn listing_text(&self, schedule: &dyn Schedule, channel: usize, program: Program) -> String;
    fn save_playlist_sort(&self, value: &'static str)
    -> Result<(), iptv_runtime::model::SaveError>;
    fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>>;
    fn notify_raw(&self, message: &str);
}

/// Reader for `(now_minute, cursor_minute, list_entry, list_empty, focused_channel)`.
pub(crate) type GuideContextReader = Rc<dyn Fn() -> (i32, i32, usize, bool, Option<usize>)>;
/// Reader for a program's description text.
pub(crate) type ProgramDescriptionReader =
    Rc<dyn Fn(&dyn Schedule, usize, Program) -> Option<String>>;
/// Reader for a channel's effective EPG time offset in minutes.
pub(crate) type GuideOffsetReader = Rc<dyn Fn(&dyn Schedule, usize) -> i32>;
/// Callback passed through a parental/settings guard.
pub(crate) type GuardedAction = Rc<dyn Fn(Box<dyn FnOnce()>)>;
/// Opener for the favorites editor overlay.
pub(crate) type FavoritesEditorOpener = Rc<dyn Fn(&ListId, Option<usize>)>;

/// Root-wired hooks for cross-owner state and navigation used by [`MenuStore`].
#[derive(Clone)]
pub(crate) struct MenuHooks {
    pub(crate) clock_text: Rc<dyn Fn(i32) -> String>,
    pub(crate) guide_context: GuideContextReader,
    pub(crate) guide_tap: Rc<dyn Fn(usize, i32)>,
    pub(crate) guide_contains_channel: Rc<dyn Fn(usize) -> bool>,
    pub(crate) now_minute: Rc<dyn Fn() -> i32>,
    pub(crate) program_description: ProgramDescriptionReader,
    pub(crate) guide_offset: GuideOffsetReader,
    pub(crate) allow_guide_channel: Rc<dyn Fn(usize) -> bool>,
    pub(crate) missing_favorites_banner: Rc<dyn Fn() -> bool>,
    pub(crate) missing_favorites_confirm: Rc<dyn Fn()>,
    pub(crate) missing_favorites_dismiss: Rc<dyn Fn()>,
    pub(crate) playback_context: Rc<dyn Fn() -> (bool, Option<usize>)>,
    pub(crate) hold_browse_playback: Rc<dyn Fn()>,
    pub(crate) can_open_player_window: Rc<dyn Fn(usize) -> bool>,
    pub(crate) open_player_window: Rc<dyn Fn(usize)>,
    pub(crate) select_archive: Rc<dyn Fn(ListId, usize, Program, bool)>,
    pub(crate) live_target: Rc<dyn Fn(usize) -> Option<ParentalTarget>>,
    pub(crate) stored_channel: Rc<dyn Fn(usize) -> Option<ChannelId>>,
    pub(crate) shown_source: Rc<dyn Fn() -> Option<SourceId>>,
    pub(crate) is_favorite: Rc<dyn Fn(usize) -> bool>,
    pub(crate) recording_channel_action: Rc<dyn Fn(Origin) -> Option<MenuItem>>,
    pub(crate) recording_details_can_record: Rc<dyn Fn(Origin, i32) -> bool>,
    pub(crate) recording_action: Rc<dyn Fn(MenuRecordingAction) -> bool>,
    pub(crate) parental_block: Rc<dyn Fn(ParentalTarget)>,
    pub(crate) parental_manage: Rc<dyn Fn()>,
    pub(crate) settings_guarded: GuardedAction,
    pub(crate) open_settings: Rc<dyn Fn()>,
    pub(crate) open_playlist_guide_actions: Rc<dyn Fn(SourceId)>,
    pub(crate) open_search: Rc<dyn Fn()>,
    pub(crate) open_favorites_editor: FavoritesEditorOpener,
    pub(crate) open_guide_assign: Rc<dyn Fn(usize)>,
    pub(crate) open_custom_group_create: Rc<dyn Fn(SourceId)>,
    pub(crate) open_custom_group_copy: Rc<dyn Fn(SourceId, ChannelScope)>,
    pub(crate) organization_action: Rc<dyn Fn(MenuOrgAction)>,
    pub(crate) sports_rows: SportsRowsReader,
    pub(crate) sports_choose: SportsChooser,
}

fn main_window_only(item: MenuItem) -> bool {
    matches!(
        item,
        MenuItem::StartFromBeginning
            | MenuItem::Settings
            | MenuItem::GroupSettings
            | MenuItem::ManageFavorites
            | MenuItem::AssignEpg
            | MenuItem::ManageParentalBlocks
    )
}

fn leave_out_main_window_only(rows: &mut Vec<Row>, surface: usize) {
    if surface != 0 {
        rows.retain(|row| !matches!(row, Row::Action { item, .. } if main_window_only(*item)));
    }
}

fn implemented(item: MenuItem, surface: usize) -> bool {
    if surface != 0 && main_window_only(item) {
        return false;
    }
    matches!(
        item,
        MenuItem::Search
            | MenuItem::Record
            | MenuItem::Settings
            | MenuItem::Description
            | MenuItem::BlockChannel
            | MenuItem::BlockGroup
            | MenuItem::ProtectChannel
            | MenuItem::ProtectGroup
            | MenuItem::ManageParentalBlocks
            | MenuItem::ManageBlocked
            | MenuItem::ToggleFavorite
            | MenuItem::StartFromBeginning
            | MenuItem::ManageFavorites
            | MenuItem::AssignEpg
            | MenuItem::HideChannel
            | MenuItem::HideGroup
            | MenuItem::ManageHidden
            | MenuItem::ReorderChannels
            | MenuItem::SortChannels
            | MenuItem::ChannelActions
            | MenuItem::ProgramActions
            | MenuItem::ChannelOptions
            | MenuItem::GroupOptions
            | MenuItem::CopyChannels
            | MenuItem::CreateGroup
    )
}

fn label(item: MenuItem, favorite: bool, blocked: bool) -> &'static str {
    use MenuItem::*;
    match item {
        Search => tr("Search"),
        Settings => tr("Settings"),
        StartFromBeginning => tr("Play from the beginning"),
        WatchInNewWindow => tr("Watch in new window"),
        Record => tr("Record"),
        RecordNow => tr("Record now"),
        CancelRecording => tr("Cancel recording"),
        StopRecording => tr("Stop recording"),
        Description => tr("Details"),
        ToggleFavorite if favorite => tr("Remove from favorites"),
        ToggleFavorite => tr("Add to favorites"),
        RenameChannel => tr("Rename channel name"),
        ResetChannelName => tr("Restore channel name"),
        BlockChannel if blocked => tr("Unblock channel"),
        BlockChannel => tr("Block channel"),
        BlockGroup if blocked => tr("Unblock group"),
        BlockGroup => tr("Block group"),
        ProtectChannel => tr("Protect channel with PIN"),
        ProtectGroup => tr("Protect group with PIN"),
        ManageParentalBlocks => tr("Manage PIN-protected content…"),
        HideChannel => tr("Hide channel"),
        AssignEpg => tr("Choose guide data…"),
        ChannelOptions => tr("Channel options…"),
        ChannelActions => tr("Channel actions…"),
        ProgramActions => tr("More options"),
        ManageFavorites => tr("Manage favorites…"),
        ManageBlocked => tr("Manage blocked channels…"),
        ManageHidden => tr("Manage hidden channels…"),
        ReorderChannels => tr("Reorder channel"),
        RemoveMissingFavorites => tr("Remove missing favorites…"),
        DismissMissingFavorites => tr("Hide the missing favorites notice"),
        SortChannels => tr("Channel order"),
        CopyChannels => tr("Copy channels to a group…"),
        CreateGroup => tr("New group…"),
        GroupOptions => tr("Group options…"),
        GroupSettings => tr("Group settings"),
        SortGroups => tr("Group order"),
        ReorderGroups => tr("Reorder group"),
        ManageGroups => tr("Manage groups"),
        RenameGroup => tr("Rename group name"),
        TogglePlaylist(_) => "",
        ReorderPlaylists => tr("Reorder playlists"),
        PlaylistOrderAdded => tr("By date added"),
        PlaylistOrderManual => tr("Custom order"),
        PlaylistOrderByName => tr("By name"),
        ResetGroupName => tr("Restore group name"),
        ShowFavoritesOnly => tr("Show favorites only"),
        GroupExternalPlayer => tr("Use external player"),
        StopExternalPlayer => tr("Turn off external player"),
        GroupEpgOffset => tr("Guide time offset"),
        DecreaseEpgOffset => tr("15 minutes earlier"),
        IncreaseEpgOffset => tr("15 minutes later"),
        ResetEpgOffset => tr("Reset to zero"),
        SaveEpgOffset => tr("Save"),
        HideGroup => tr("Hide group"),
        Sports(_) => "",
    }
}

fn group_target(scope: Option<&(SourceId, Kind)>) -> Option<ParentalTarget> {
    let (source, kind) = scope?;
    let id = match kind {
        Kind::GroupChannels(id) => id.as_str().to_owned(),
        Kind::CustomChannels(id) => return Some(ParentalTarget::custom_group(source.0, id.0)),
        _ => return None,
    };
    Some(ParentalTarget {
        source: source.0,
        kind: iptv_core::parental::ContentKind::Group,
        id,
    })
}

fn sports_heading(heading: Heading) -> &'static str {
    match heading {
        Heading::WhereToWatch => tr("Where to watch"),
        Heading::NotSure => tr("Not sure which channel. These might be showing it"),
        Heading::More => tr("More"),
        Heading::PlaylistOrder | Heading::Program | Heading::Channel | Heading::Group => "",
    }
}

fn heading_playlist(list: &ListId) -> Option<SourceId> {
    match list {
        ListId::Group(key) => Some(SourceId(key.strip_prefix("playlist:")?.parse().ok()?)),
        _ => None,
    }
}

fn offset_label(minutes: i32) -> String {
    let sign = match minutes.signum() {
        -1 => "−",
        1 => "+",
        _ => "",
    };
    let minutes = minutes.abs();
    format!("{sign}{}:{:02}", minutes / 60, minutes % 60)
}

fn origin_program(schedule: &dyn Schedule, origin: Origin) -> Program {
    let minute = schedule
        .listing_start(origin.channel)
        .map_or(origin.program_start, |start| {
            origin.program_start.max(start)
        });
    schedule.program_at(origin.channel, minute)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuCatalog {
    Combined,
    Single(Option<SourceId>),
}

/// Feature store owning one window's context menu and description popover state.
#[derive(Clone, Copy)]
pub(crate) struct MenuStore {
    surface: usize,
    menu: Signal<Option<Menu>>,
    menu_catalog: Stored<Option<MenuCatalog>>,
    menu_source_incarnation: Stored<Option<(SourceId, String)>>,
    description: Signal<Option<Origin>>,
    description_scroll: FocusScroll,
    revision: Signal<u64>,
    port: Stored<Rc<dyn MenuPort>>,
    tasks: Stored<Rc<dyn TaskPort>>,
    notices: Stored<Rc<dyn NoticePort>>,
    hooks: Stored<MenuHooks>,
    /// Whether a Sports panel is open is the window's list of open surfaces;
    /// the menu shows it, and holds what it shows (rows, nested panels).
    surfaces: SurfacesStore,
    /// Times the window's menu bind effect has run.
    #[cfg(test)]
    bind_runs: Stored<usize>,
}

impl MenuStore {
    pub(crate) fn new(
        surface: usize,
        port: impl MenuPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        surfaces: SurfacesStore,
        hooks: MenuHooks,
    ) -> Self {
        let store = Self {
            surface,
            menu: signal(None),
            menu_catalog: stored(None),
            menu_source_incarnation: stored(None),
            description: signal(None),
            description_scroll: FocusScroll::new(),
            revision: signal(0),
            port: stored(Rc::new(port) as Rc<dyn MenuPort>),
            tasks: stored(Rc::new(tasks) as Rc<dyn TaskPort>),
            notices: stored(Rc::new(notices) as Rc<dyn NoticePort>),
            hooks: stored(hooks),
            surfaces,
            #[cfg(test)]
            bind_runs: stored(0),
        };
        let panel = computed(move || surfaces.panel());
        effect(move || {
            let panel = panel.get();
            untracked(|| store.follow_panel(panel));
        });
        store
    }

    /// Shows the Sports panel the list says is open, or clears the one it
    /// showed once the list no longer has it.
    fn follow_panel(&self, panel: Option<(Panel, bool)>) {
        let Some((panel, playing_context)) = panel else {
            if self.shows_sports() {
                self.menu.set(None);
                self.description.set(None);
            }
            return;
        };
        let Some(rows) = (self.hooks().sports_rows)(&panel) else {
            // What it is about is gone: there is nothing to show.
            self.surfaces.close_panel_alone();
            return;
        };
        self.description.set(None);
        let mut menu = sports_menu(panel, rows);
        menu.playing_context = playing_context;
        self.show_menu(menu);
    }

    fn shows_sports(&self) -> bool {
        self.menu.with_untracked(|menu| {
            menu.as_ref()
                .is_some_and(|menu| matches!(menu.target, Target::Sports(_)))
        })
    }

    fn port(&self) -> Rc<dyn MenuPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn catalog(&self) -> MenuCatalog {
        if self.port().combined_active() {
            MenuCatalog::Combined
        } else {
            MenuCatalog::Single((self.hooks().shown_source)())
        }
    }

    fn show_menu(&self, menu: Menu) {
        if !matches!(menu.target, Target::Sports(_)) {
            // Another menu takes the place of the panel.
            self.surfaces.close_panel_alone();
        }
        let catalog = self.catalog();
        let source_incarnation = self.channel_scope(&menu.list).and_then(|(source, _)| {
            self.port()
                .playlists()
                .into_iter()
                .find(|playlist| playlist.id == source)
                .map(|playlist| (source, playlist.incarnation))
        });
        self.menu_catalog.with(|open| *open = Some(catalog));
        self.menu_source_incarnation
            .with(|open| *open = source_incarnation);
        self.menu.set(Some(menu));
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.tasks.with(|t| Rc::clone(t))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.notices.with(|n| Rc::clone(n))
    }

    fn hooks(&self) -> MenuHooks {
        self.hooks.with(|h| h.clone())
    }

    fn current_list(&self) -> ListId {
        let (_, _, entry, _, _) = (self.hooks().guide_context)();
        ListId::of(entry, &*self.port().schedule())
    }

    fn all_favorites(&self, list: &ListId) -> bool {
        *list == ListId::Favorites && self.port().combined_active()
    }

    fn playlist_menu(&self, list: &ListId) -> bool {
        *list == ListId::All && self.port().combined_active()
    }

    fn is_playlist_menu(&self, menu: &Menu) -> bool {
        matches!(menu.target, Target::Group(GroupMenuKind::Options(_)))
            && self.playlist_menu(&menu.list)
    }

    fn channel_scope(&self, list: &ListId) -> Option<(SourceId, Kind)> {
        let port = self.port();
        match list {
            ListId::Group(key) => {
                if let Some(source) = key.strip_prefix("playlist:") {
                    return Some((SourceId(source.parse().ok()?), Kind::Channels));
                }
                let (source, id) = port.combined_owner(key)?;
                Some((source, Kind::group_channels(&id)))
            }
            ListId::All | ListId::Favorites if !port.combined_active() => {
                let kind = if *list == ListId::Favorites {
                    Kind::Favorites
                } else {
                    Kind::Channels
                };
                Some(((self.hooks().shown_source)()?, kind))
            }
            _ => None,
        }
    }

    fn management_source(
        &self,
        list: &ListId,
        scope: Option<&(SourceId, Kind)>,
    ) -> Option<SourceId> {
        if let Some((source, _)) = scope {
            Some(*source)
        } else if *list == ListId::Recent && !self.port().combined_active() {
            (self.hooks().shown_source)()
        } else {
            None
        }
    }

    fn copy_scope(
        &self,
        list: &ListId,
        scope: Option<&(SourceId, Kind)>,
    ) -> Option<(SourceId, ChannelScope)> {
        let source = self.management_source(list, scope)?;
        let channels = match scope.map(|(_, kind)| kind) {
            Some(Kind::GroupChannels(id)) => ChannelScope::Group(id.clone()),
            Some(Kind::CustomChannels(id)) => ChannelScope::Custom(*id),
            _ => ChannelScope::All,
        };
        Some((source, channels))
    }

    fn can_reorder_channels(&self, list: &ListId, scope: Option<&(SourceId, Kind)>) -> bool {
        let fav_ok = || self.port().visible_favorite_count() >= 2;
        match scope {
            Some((_, Kind::Favorites)) => fav_ok(),
            Some(_) => true,
            None => self.all_favorites(list) && fav_ok(),
        }
    }

    fn list_preferences(&self, list: &ListId) -> GroupPreferences {
        let schedule = self.port().schedule();
        match list.resolve(&*schedule).map(Entry::at) {
            Some(Entry::Group(group)) => schedule.group_preferences(group),
            Some(Entry::All) => GroupPreferences {
                sort: schedule.channel_sort(),
                ..GroupPreferences::default()
            },
            _ => GroupPreferences::default(),
        }
    }

    fn menu_channel(&self, target: &Target) -> Option<usize> {
        self.port().schedule().find_channel(target.channel_key()?)
    }

    fn program_origin(&self, target: &Target) -> Option<Origin> {
        let start = match target {
            Target::Program { program, .. } | Target::Channel { program, .. } => program.start,
            Target::Group(_) | Target::Sports(_) => return None,
        };
        Some(Origin {
            channel: self.menu_channel(target)?,
            program_start: start,
        })
    }

    /// Reads what the guide has at `origin` now, for [`still_on_program`].
    fn still_on(
        &self,
        schedule: &dyn Schedule,
        origin: Origin,
        program: Program,
        offset: i32,
    ) -> bool {
        let now = (
            origin_program(schedule, origin),
            (self.hooks().guide_offset)(schedule, origin.channel),
        );
        still_on_program((program, offset), now)
    }

    /// How the block of the channel or group a Block row names reads.
    fn block_reading(&self, list: &ListId, item: MenuItem, channel: Option<usize>) -> BlockReading {
        let schedule = self.port().schedule();
        match item {
            MenuItem::BlockChannel => BlockReading::of(
                BlockKind::Channel,
                channel.map_or(Block::None, |ch| schedule.channel_block(ch)),
            ),
            MenuItem::BlockGroup => {
                let blocked = matches!(list.resolve(&*schedule).map(Entry::at), Some(Entry::Group(group)) if schedule.group_blocked(group));
                BlockReading::of(
                    BlockKind::Group,
                    if blocked { Block::Group } else { Block::None },
                )
            }
            _ => BlockReading::Unblocked,
        }
    }

    fn block_target(
        &self,
        item: MenuItem,
        channel: Option<usize>,
        scope: Option<&(SourceId, Kind)>,
    ) -> Option<ParentalTarget> {
        match item {
            MenuItem::BlockChannel | MenuItem::ProtectChannel => {
                (self.hooks().live_target)(channel?)
            }
            MenuItem::BlockGroup | MenuItem::ProtectGroup => group_target(scope),
            _ => None,
        }
    }

    fn program_rows(&self, origin: Origin, program: Program, list: &ListId) -> Vec<Row> {
        let port = self.port();
        let hooks = self.hooks();
        let (now, _, _, _, _) = (hooks.guide_context)();
        let channel = origin.channel;
        let schedule = port.schedule();
        let scope = list
            .resolve(&*port.schedule())
            .and_then(|_| self.channel_scope(list));
        let recording = (hooks.recording_channel_action)(origin).map(|action| {
            if action == MenuItem::RecordNow {
                MenuItem::Record
            } else {
                action
            }
        });
        let mut rows = program_menu(
            program,
            schedule.catchup_days(channel),
            now,
            recording,
            |item| match item {
                MenuItem::Record | MenuItem::StopRecording | MenuItem::CancelRecording => true,
                MenuItem::ManageHidden | MenuItem::ManageBlocked => scope.is_some(),
                MenuItem::ReorderChannels => self.can_reorder_channels(list, scope.as_ref()),
                MenuItem::GroupOptions => scope.is_some() || self.all_favorites(list),
                MenuItem::SortChannels => scope
                    .as_ref()
                    .is_some_and(|(_, kind)| *kind != Kind::Favorites),
                MenuItem::CopyChannels => {
                    self.surface == 0 && self.copy_scope(list, scope.as_ref()).is_some()
                }
                MenuItem::CreateGroup => {
                    self.surface == 0 && self.management_source(list, scope.as_ref()).is_some()
                }
                _ => implemented(item, self.surface),
            },
        );
        let auxiliary = self.surface != 0;
        leave_out_main_window_only(&mut rows, self.surface);
        if group_target(scope.as_ref()).is_none() {
            rows.retain(|row| {
                !matches!(
                    row,
                    Row::Action {
                        item: MenuItem::BlockGroup | MenuItem::HideGroup | MenuItem::ProtectGroup,
                        ..
                    }
                )
            });
        }
        if port.player_popups_supported() && !auxiliary && program.airing(now) == Airing::Live {
            rows.insert(
                3,
                Row::Action {
                    item: MenuItem::WatchInNewWindow,
                    enabled: (hooks.can_open_player_window)(channel),
                },
            );
        }
        self.disable_group_blocked(&mut rows, list, channel);
        rows
    }

    fn channel_rows(&self, origin: Origin, list: &ListId, current: bool) -> Vec<Row> {
        let port = self.port();
        let hooks = self.hooks();
        let schedule = port.schedule();
        let new_window = (port.player_popups_supported() && self.surface == 0)
            .then(|| (hooks.can_open_player_window)(origin.channel));
        let scope = list
            .resolve(&*schedule)
            .and_then(|_| self.channel_scope(list));
        let name_overridden = (hooks.stored_channel)(origin.channel)
            .is_some()
            .then(|| schedule.channel_name_overridden(origin.channel));
        let mut rows = channel_menu(
            current
                .then(|| (hooks.recording_channel_action)(origin))
                .flatten(),
            new_window,
            name_overridden,
            |item| {
                if item == MenuItem::ReorderChannels {
                    self.can_reorder_channels(list, scope.as_ref())
                } else {
                    scope
                        .as_ref()
                        .is_some_and(|(_, kind)| *kind != Kind::Favorites)
                }
            },
        );
        leave_out_main_window_only(&mut rows, self.surface);
        if !current {
            for row in &mut rows {
                if let Row::Action {
                    item: MenuItem::ProgramActions,
                    enabled,
                } = row
                {
                    *enabled = false;
                }
            }
        }
        self.disable_group_blocked(&mut rows, list, origin.channel);
        rows
    }

    /// A channel blocked only through its group cannot be blocked or
    /// unblocked on its own: its Block row is disabled (and reads "Blocked
    /// by group"), as the organization editor reads it.
    fn disable_group_blocked(&self, rows: &mut [Row], list: &ListId, channel: usize) {
        if self.block_reading(list, MenuItem::BlockChannel, Some(channel)) != BlockReading::ByGroup
        {
            return;
        }
        for row in rows {
            if let Row::Action {
                item: MenuItem::BlockChannel,
                enabled,
            } = row
            {
                *enabled = false;
            }
        }
    }

    fn push_missing_favorites(&self, rows: &mut Vec<Row>) {
        if self.port().missing_favorites_empty() {
            return;
        }
        rows.push(Row::Action {
            item: MenuItem::RemoveMissingFavorites,
            enabled: true,
        });
        if (self.hooks().missing_favorites_banner)() {
            rows.push(Row::Action {
                item: MenuItem::DismissMissingFavorites,
                enabled: true,
            });
        }
    }

    fn group_option_rows(&self, list: &ListId, opened_from: GroupMenuEntry) -> Option<Vec<Row>> {
        use MenuItem::*;
        let port = self.port();
        let schedule = port.schedule();
        let entry = list.resolve(&*schedule);
        let scope = entry.and_then(|_| self.channel_scope(list));
        let kind = scope.as_ref().map(|(_, kind)| kind);
        let mut rows: Vec<Row> = if self.playlist_menu(list) {
            let stored = port.playlists();
            if stored.is_empty() {
                return None;
            }
            stored
                .into_iter()
                .map(|playlist| Row::Action {
                    item: TogglePlaylist(playlist.id),
                    enabled: true,
                })
                .collect()
        } else if entry.is_some() && self.all_favorites(list) {
            let mut rows = vec![Row::Action {
                item: ReorderChannels,
                enabled: port.visible_favorite_count() >= 2,
            }];
            self.push_missing_favorites(&mut rows);
            return Some(rows);
        } else {
            kind?;
            Vec::new()
        };
        let can_reorder_playlists = rows.len() > 1 && port.playlists_by_hand();
        let named = group_target(scope.as_ref()).is_some();
        let reorderable = named
            && matches!(
                entry.map(Entry::at),
                Some(Entry::Group(group)) if matches!(schedule.group_label(group), GroupName::Named(_))
            );
        let can_manage = kind.is_some_and(|kind| *kind != Kind::Favorites);
        let renamed = matches!(
            entry.map(Entry::at),
            Some(Entry::Group(group)) if schedule.group_name_overridden(group)
        );
        rows.extend(
            group_options(|item| match item {
                ReorderPlaylists => can_reorder_playlists,
                RenameGroup | ResetGroupName | BlockGroup | HideGroup => named,
                ReorderGroups | SortGroups => reorderable,
                SortChannels | ManageGroups => can_manage,
                ReorderChannels => kind.is_some(),
                _ => false,
            })
            .into_iter()
            .map(|row| match row {
                Row::Action {
                    item: ResetGroupName,
                    ..
                } => Row::Action {
                    item: ResetGroupName,
                    enabled: renamed,
                },
                Row::Action {
                    item: ReorderChannels,
                    ..
                } => Row::Action {
                    item: ReorderChannels,
                    enabled: self.can_reorder_channels(list, scope.as_ref()),
                },
                row => row,
            }),
        );
        if kind == Some(&Kind::Favorites) {
            self.push_missing_favorites(&mut rows);
        }
        if opened_from == GroupMenuEntry::Program && group_target(scope.as_ref()).is_some() {
            rows.push(Row::Action {
                item: MenuItem::GroupSettings,
                enabled: true,
            });
        }
        leave_out_main_window_only(&mut rows, self.surface);
        Some(rows)
    }

    fn open_program_at(&self, channel: usize, minute: i32, list: ListId, playing_context: bool) {
        let port = self.port();
        let schedule = port.schedule();
        let Some(key) = schedule.channel_key(channel) else {
            return;
        };
        let program = schedule.program_at(channel, minute);
        let origin = Origin {
            channel,
            program_start: program.start,
        };
        let offset = (self.hooks().guide_offset)(&*schedule, channel);
        let rows = self.program_rows(origin, program, &list);
        (self.hooks().recording_action)(MenuRecordingAction::Remember(origin));
        let target = Target::Program {
            channel: key,
            program,
            offset,
        };
        let mut menu = Menu::new(rows, target, list);
        menu.playing_context = playing_context;
        self.show_menu(menu);
    }

    fn open_channel_at(&self, channel: usize, minute: i32, list: ListId, playing_context: bool) {
        let port = self.port();
        let schedule = port.schedule();
        let Some(key) = schedule.channel_key(channel) else {
            return;
        };
        let program = schedule.program_at(channel, minute);
        let origin = Origin {
            channel,
            program_start: program.start,
        };
        let offset = (self.hooks().guide_offset)(&*schedule, channel);
        let rows = self.channel_rows(origin, &list, true);
        let mut menu = Menu::new(
            rows,
            Target::Channel {
                channel: key,
                program,
                offset,
            },
            list,
        );
        menu.playing_context = playing_context;
        self.show_menu(menu);
    }

    fn show_group_options(&self, list: ListId, entry: GroupMenuEntry) -> bool {
        let port = self.port();
        let hooks = self.hooks();
        if let Some(id) = heading_playlist(&list) {
            let open_actions = Rc::clone(&hooks.open_playlist_guide_actions);
            return guard_playlist_action(
                id,
                move || port.playlists(),
                &*hooks.settings_guarded,
                move || open_actions(id),
            );
        }
        let Some(rows) = self.group_option_rows(&list, entry) else {
            return false;
        };
        self.show_menu(Menu::new(
            rows,
            Target::Group(GroupMenuKind::Options(entry)),
            list,
        ));
        true
    }

    fn open_group_settings(&self, list: ListId, parent: Option<Menu>) {
        let mut menu = Menu::new(
            self.group_settings_rows(&list),
            Target::Group(GroupMenuKind::Settings),
            list,
        );
        menu.parent = parent.map(Box::new);
        self.show_menu(menu);
    }

    fn group_settings_rows(&self, list: &ListId) -> Vec<Row> {
        let port = self.port();
        let preferences = self.list_preferences(list);
        vec![
            Row::Action {
                item: MenuItem::ShowFavoritesOnly,
                enabled: true,
            },
            Row::Action {
                item: MenuItem::GroupExternalPlayer,
                enabled: port.external_player_supported()
                    && (preferences.external_player || port.external_player_available()),
            },
            Row::Action {
                item: MenuItem::GroupEpgOffset,
                enabled: true,
            },
            Row::Action {
                item: MenuItem::ManageGroups,
                enabled: true,
            },
        ]
    }

    fn empty_group_list(&self) -> Option<ListId> {
        let (_, _, _, empty, _) = (self.hooks().guide_context)();
        if self.surface != 0 || !empty {
            return None;
        }
        self.revision.get();
        let list = self.current_list();
        group_target(self.channel_scope(&list).as_ref()).map(|_| list)
    }

    fn timed_listing(&self, menu: &Menu, title: String, program: Program) -> String {
        let title = crate::kit::listing_labels::history_title(title, menu.list == ListId::Recent);
        let clock = self.hooks().clock_text;
        let times = format!("{}–{}", clock(program.start), clock(program.end));
        if title.is_empty() {
            times
        } else {
            format!("{title} · {times}")
        }
    }

    fn heading_text(&self, menu: &Menu, heading: Heading) -> String {
        let port = self.port();
        if let Some(offset) = menu.group_offset {
            return format!("{} · {}", tr("Guide time offset"), offset_label(offset));
        }
        let schedule = port.schedule();
        match heading {
            Heading::Program => {
                self.program_origin(&menu.target)
                    .map_or_else(String::new, |origin| {
                        let p = origin_program(&*schedule, origin);
                        self.timed_listing(
                            menu,
                            port.listing_text(&*schedule, origin.channel, p),
                            p,
                        )
                    })
            }
            Heading::Channel => self
                .menu_channel(&menu.target)
                .map_or_else(String::new, |ch| {
                    history_channel(schedule.channel_name(ch), menu.list == ListId::Recent)
                }),
            Heading::PlaylistOrder => tr("Playlist order").to_owned(),
            Heading::WhereToWatch | Heading::NotSure | Heading::More => {
                sports_heading(heading).to_owned()
            }
            Heading::Group => menu
                .list
                .resolve(&*schedule)
                .map_or_else(String::new, |entry| {
                    group_label(iptv_presentation::lists::entry_name(entry, &*schedule))
                }),
        }
    }

    fn preference_label(&self, item: MenuItem, list: &ListId) -> Option<String> {
        use MenuItem::*;
        let state_label = |on| if on { tr("On") } else { tr("Off") };
        Some(match item {
            SortGroups => {
                let schedule = self.port().schedule();
                let order = match list.resolve(&*schedule).map(Entry::at) {
                    Some(Entry::Group(group)) => schedule.groups_order(group),
                    _ => Default::default(),
                };
                let method = sort_label(order);
                trf("Group order: {method}", &[("method", method.into())])
            }
            SortChannels => {
                let sort = sort_label(self.list_preferences(list).sort);
                trf("Channel order: {method}", &[("method", sort.into())])
            }
            ShowFavoritesOnly => {
                let state = state_label(self.list_preferences(list).favorites_only);
                trf("Show favorites only: {state}", &[("state", state.into())])
            }
            GroupExternalPlayer => {
                let state = state_label(self.list_preferences(list).external_player);
                trf("Use external player: {state}", &[("state", state.into())])
            }
            GroupEpgOffset => {
                let offset = offset_label(self.list_preferences(list).epg_offset_minutes);
                trf(
                    "Guide time offset: {offset}",
                    &[("offset", (&offset).into())],
                )
            }
            _ => return None,
        })
    }

    fn spawn_org_save(&self, source: SourceId, fut: BoxFuture<Result<(), ()>>) {
        let port = self.port();
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            match fut.await {
                Ok(()) => port.organization_changed(source),
                Err(()) => notices.notify(StoreNotice::ChangeSaveFailed),
            }
        }));
    }

    pub(crate) fn on_external_changed(&self) {
        self.revision.update(|r| *r = r.wrapping_add(1));
    }

    pub(crate) fn is_menu_open(&self) -> bool {
        self.menu.with(Option::is_some)
    }

    pub(crate) fn is_playlist_popup_open(&self) -> bool {
        self.menu
            .with(|menu| menu.as_ref().is_some_and(|m| self.is_playlist_menu(m)))
    }

    pub(crate) fn is_description_open(&self) -> bool {
        self.description.with(Option::is_some)
    }

    pub(crate) fn is_description_open_untracked(&self) -> bool {
        self.description.with_untracked(Option::is_some)
    }

    pub(crate) fn has_horizontal_stepper(&self) -> bool {
        self.menu
            .with(|menu| menu.as_ref().is_some_and(|m| m.group_offset.is_some()))
    }

    pub(crate) fn description_scroll(&self) -> FocusScroll {
        self.description_scroll
    }

    pub(crate) fn open_description(&self, origin: Origin) {
        (self.hooks().recording_action)(MenuRecordingAction::Remember(origin));
        self.description.set(Some(origin));
    }

    pub(crate) fn close_description(&self) {
        self.description.set(None);
    }

    pub(crate) fn has_group_options(&self, entry: usize) -> bool {
        let schedule = self.port().schedule();
        if entry >= iptv_presentation::lists::entry_count(&*schedule) {
            return false;
        }
        let list = ListId::of(entry, &*schedule);
        heading_playlist(&list).is_some()
            || self.playlist_menu(&list)
            || self.all_favorites(&list)
            || self.channel_scope(&list).is_some()
    }

    pub(crate) fn open(&self) {
        let hooks = self.hooks();
        let (now, cursor, _, _, focused) = (hooks.guide_context)();
        let (fullscreen, playing) = (hooks.playback_context)();
        let playing_context = fullscreen && playing.is_some();
        let (channel, minute) = match (fullscreen, playing) {
            (true, Some(ch)) => (ch, now),
            _ => {
                let Some(ch) = focused else {
                    return;
                };
                (ch, cursor)
            }
        };
        self.open_program_at(channel, minute, self.current_list(), playing_context);
    }

    pub(crate) fn open_channel(&self, channel: usize) {
        let now = (self.hooks().now_minute)();
        self.open_channel_at(channel, now, self.current_list(), false);
    }

    pub(crate) fn open_at(&self, channel: usize) {
        let hooks = self.hooks();
        batch(|| {
            let (_, cursor, _, _, _) = (hooks.guide_context)();
            (hooks.guide_tap)(channel, cursor);
            (hooks.hold_browse_playback)();
            let (_, cursor, _, _, _) = (hooks.guide_context)();
            self.open_channel_at(channel, cursor, self.current_list(), false);
        });
    }

    pub(crate) fn open_timeline_context(&self) {
        let hooks = self.hooks();
        (hooks.hold_browse_playback)();
        let (_, cursor, _, _, focused) = (hooks.guide_context)();
        if let Some(channel) = focused {
            self.open_channel_at(channel, cursor, self.current_list(), false);
        } else {
            self.open_empty_group_settings();
        }
    }

    pub(crate) fn open_group_options(&self, entry: usize) -> bool {
        let schedule = self.port().schedule();
        if entry >= iptv_presentation::lists::entry_count(&*schedule) {
            return false;
        }
        let list = ListId::of(entry, &*schedule);
        self.show_group_options(list, GroupMenuEntry::Heading)
    }

    pub(crate) fn open_playlist_order(&self, id: SourceId) {
        let mut menu = Menu::new(
            playlist_order_rows(),
            Target::Group(GroupMenuKind::PlaylistOrder(id)),
            ListId::Group(format!("playlist:{}", id.0)),
        );
        let current = match self.port().playlist_sort_choice() {
            "added" => MenuItem::PlaylistOrderAdded,
            "name" => MenuItem::PlaylistOrderByName,
            _ => MenuItem::PlaylistOrderManual,
        };
        menu.focus_on(current);
        self.show_menu(menu);
    }

    pub(crate) fn empty_group_settings_available(&self) -> bool {
        self.empty_group_list().is_some()
    }

    pub(crate) fn open_empty_group_settings(&self) -> bool {
        let Some(list) = self.empty_group_list() else {
            return false;
        };
        self.open_group_settings(list, None);
        true
    }

    pub(crate) fn offer_external_player_reset(&self, list: ListId) {
        self.show_menu(Menu::new(
            external_player_reset_rows(),
            Target::Group(GroupMenuKind::ExternalPlayerReset),
            list,
        ));
    }

    /// Opens a Sports panel (a game, a bye week, a team's or a group's
    /// options) as the context menu, focused on its first action. Returns
    /// whether it is open: it is not when its rows are gone.
    pub(crate) fn open_sports(&self, panel: Panel, playing_context: bool) -> bool {
        self.surfaces.open_panel(panel, playing_context);
        self.surfaces.panel_untracked().is_some()
    }

    /// Subscribes the caller to the open Sports panel's rows, so a change
    /// in the hub (a reminder saved, a channel verified) re-syncs them.
    pub(crate) fn track_sports(&self) {
        let panel = self
            .menu
            .with_untracked(|menu| match &menu.as_ref()?.target {
                Target::Sports(panel) => Some(panel.clone()),
                _ => None,
            });
        if let Some(panel) = panel {
            (self.hooks().sports_rows)(&panel);
        }
    }

    /// The open Sports panel and whether it came from full-screen video.
    pub(crate) fn sports_panel(&self) -> Option<(Panel, bool)> {
        self.surfaces.panel()?;
        self.menu.with(|menu| {
            let menu = menu.as_ref()?;
            match &menu.target {
                Target::Sports(panel) => Some((panel.clone(), menu.playing_context)),
                _ => None,
            }
        })
    }

    pub(crate) fn back(&self) {
        self.sync_rows();
        if let Some(parent) = self.menu.with(|menu| menu.as_ref()?.parent.clone()) {
            self.show_menu(*parent);
            return;
        }
        self.close();
    }

    pub(crate) fn close(&self) {
        let hooks = self.hooks();
        let sports = self.sports_panel().is_some();
        let current_list = self.current_list();
        let origin = self
            .menu
            .with(|m| {
                let menu = m.as_ref().filter(|menu| menu.list == current_list)?;
                matches!(menu.target, Target::Program { .. })
                    .then(|| self.program_origin(&menu.target))
                    .flatten()
            })
            .or_else(|| self.description.get());
        self.menu.set(None);
        self.description.set(None);
        let (fullscreen, _) = (hooks.playback_context)();
        if let Some(origin) = origin
            && !fullscreen
            && (hooks.guide_contains_channel)(origin.channel)
        {
            (hooks.guide_tap)(origin.channel, origin.program_start);
        }
        if sports {
            self.surfaces.close_panel();
        }
    }

    /// Closes the menu without the viewer having dismissed it: an action
    /// was taken, or what it showed is gone.
    pub(crate) fn close_silent(&self) {
        self.surfaces.close_panel_alone();
        self.menu.set(None);
        self.description.set(None);
    }

    pub(crate) fn catalog_changed(&self) {
        self.sync_rows();
        self.description.set(None);
    }

    pub(crate) fn invalidate_shifted_context(
        &self,
        before: Rc<dyn Schedule>,
        after: Rc<dyn Schedule>,
    ) {
        let guide_offset = Rc::clone(&self.hooks().guide_offset);
        let before_shifted = Rc::clone(&before);
        let shifted = move |channel: usize| {
            before_shifted
                .channel_key(channel)
                .and_then(|key| after.find_channel(&key))
                .is_some_and(|next| {
                    guide_offset(&*before_shifted, channel) != guide_offset(&*after, next)
                })
        };
        let program_shifted = |menu: &Menu| {
            matches!(&menu.target, Target::Program { channel, .. }
                if before.find_channel(channel).is_some_and(&shifted))
        };
        if let Some(mut menu) = self.menu.get_untracked() {
            if program_shifted(&menu) {
                self.menu.set(None);
            } else if remove_shifted_parent(&mut menu, &program_shifted) {
                self.menu.set(Some(menu));
            }
        }
        if self
            .description
            .get_untracked()
            .is_some_and(|origin| shifted(origin.channel))
        {
            self.description.set(None);
        }
    }

    pub(crate) fn key_description(&self, action: Action) {
        if matches!(action, Action::Select | Action::Record)
            && let Some(origin) = self.description.get_untracked()
        {
            (self.hooks().recording_action)(MenuRecordingAction::RecordDetails(origin));
            return;
        }
        match action {
            Action::MoveUp => self
                .description_scroll
                .scroll_by(-crate::kit::scale::now() * 96.0),
            Action::MoveDown => self
                .description_scroll
                .scroll_by(crate::kit::scale::now() * 96.0),
            Action::Back => self.back(),
            // Info or a key bound to them, which opened them over the
            // video, closes them too.
            Action::ShowMenu | Action::ShowInfo | Action::ShowDetails => self.close(),
            _ => {}
        }
    }

    pub(crate) fn key_menu(&self, action: Action) {
        match action {
            Action::MoveUp => self
                .menu
                .update(|m| m.as_mut().into_iter().for_each(|m| m.move_focus(-1))),
            Action::MoveDown => self
                .menu
                .update(|m| m.as_mut().into_iter().for_each(|m| m.move_focus(1))),
            Action::MoveLeft | Action::MoveRight => self.menu.update(|menu| {
                if let Some(menu) = menu {
                    menu.step_group_offset(if action == Action::MoveLeft { -1 } else { 1 });
                }
            }),
            Action::Select => {
                if let Some(item) = self.menu.with(|m| m.as_ref().and_then(|m| m.focused())) {
                    self.perform(item, MenuActivation::SELECT);
                }
            }
            Action::Back => self.back(),
            Action::ShowMenu => {
                if !self.context_focused() {
                    self.close();
                }
            }

            Action::ShowInfo | Action::ShowDetails
                if matches!(self.sports_panel(), Some((Panel::Game { .. }, true))) =>
            {
                self.close();
            }
            _ => {}
        }
    }

    fn channel_answer(&self, menu: &Menu, item: MenuItem) -> Option<Panel> {
        let Target::Sports(panel @ Panel::Game { event, .. }) = &menu.target else {
            return None;
        };
        let MenuItem::Sports(
            SportsItem::Watch(channel)
            | SportsItem::Switch(channel)
            | SportsItem::FromKickoff(channel)
            | SportsItem::ChannelInfo(channel),
        ) = item
        else {
            return None;
        };
        let row = Row::Action {
            item,
            enabled: true,
        };
        if !menu.rows.contains(&row) {
            return None;
        }
        let source = (self.hooks().sports_rows)(panel)?;
        (panel_line(&source, &row)?.tag == Some(PanelTag::Confirmed)).then(|| {
            Panel::ChannelAnswer {
                event: event.clone(),
                channel,
            }
        })
    }

    fn context_focused(&self) -> bool {
        let item = self
            .menu
            .with_untracked(|menu| menu.as_ref().and_then(Menu::focused));
        item.is_some_and(|item| self.row_context(item))
    }

    fn row_context(&self, item: MenuItem) -> bool {
        self.sync_rows();
        let Some(mut parent) = self.menu.get_untracked() else {
            return false;
        };
        let Some(panel) = self.channel_answer(&parent, item) else {
            return false;
        };
        let Some(rows) = (self.hooks().sports_rows)(&panel) else {
            return false;
        };
        parent.focus_on(item);
        let mut menu = sports_menu(panel, rows);
        menu.playing_context = parent.playing_context;
        menu.parent = Some(Box::new(parent));
        self.show_menu(menu);
        true
    }

    pub(crate) fn record_description(&self) {
        if let Some(origin) = self.description.get_untracked() {
            (self.hooks().recording_action)(MenuRecordingAction::RecordDetails(origin));
        }
    }

    pub(crate) fn sync_rows(&self) {
        let Some(menu) = self.menu.get_untracked() else {
            return;
        };
        let catalog = self.catalog();
        let sports = matches!(menu.target, Target::Sports(_));
        let next = if sports || self.menu_catalog.with(|opened| *opened == Some(catalog)) {
            self.refresh_menu(menu.clone())
        } else {
            None
        };
        if sports && next.is_none() {
            self.close();
        } else if next.as_ref() != Some(&menu) {
            self.menu.set(next);
        }
    }

    fn refresh_menu(&self, mut menu: Menu) -> Option<Menu> {
        let rows = self.current_rows(&menu)?;
        if menu.rows != rows {
            menu.replace_rows(rows);
        }
        menu.parent = menu
            .parent
            .take()
            .and_then(|parent| self.refresh_menu(*parent).map(Box::new));
        Some(menu)
    }

    fn current_rows(&self, menu: &Menu) -> Option<Vec<Row>> {
        if let Target::Sports(panel) = &menu.target {
            let rows = (self.hooks().sports_rows)(panel)?;
            return Some(rows.rows.into_iter().map(|(row, _)| row).collect());
        }
        let schedule = self.port().schedule();
        let list = &menu.list;
        match menu.target {
            Target::Group(GroupMenuKind::Options(entry)) => self.group_option_rows(list, entry),
            Target::Group(GroupMenuKind::PlaylistOrder(id)) => self
                .port()
                .playlists()
                .iter()
                .any(|playlist| playlist.id == id)
                .then(playlist_order_rows),
            Target::Group(kind) => {
                list.resolve(&*schedule)?;
                group_target(self.channel_scope(list).as_ref())?;
                match kind {
                    GroupMenuKind::Settings => Some(self.group_settings_rows(list)),
                    GroupMenuKind::Offset => {
                        Some(group_offset_menu(list.clone(), menu.group_offset?).rows)
                    }
                    GroupMenuKind::ExternalPlayerReset => Some(external_player_reset_rows()),
                    GroupMenuKind::Options(_) | GroupMenuKind::PlaylistOrder(_) => None,
                }
            }
            Target::Sports(_) => None,
            Target::Program {
                program, offset, ..
            } => {
                let origin = self.program_origin(&menu.target)?;
                let mut rows = self.program_rows(origin, origin_program(&*schedule, origin), list);
                if !self.still_on(&*schedule, origin, program, offset) {
                    // A late page can replace this listing without changing
                    // the channel or group addressed by the other actions.
                    rows.retain(|row| {
                        !matches!(
                            row,
                            Row::Heading(Heading::Program)
                                | Row::Action {
                                    item: MenuItem::StartFromBeginning
                                        | MenuItem::Record
                                        | MenuItem::StopRecording
                                        | MenuItem::CancelRecording
                                        | MenuItem::Description,
                                    ..
                                }
                        )
                    });
                }
                Some(rows)
            }
            Target::Channel {
                program, offset, ..
            } => {
                let origin = self.program_origin(&menu.target)?;
                let current = self.still_on(&*schedule, origin, program, offset);
                Some(self.channel_rows(origin, list, current))
            }
        }
    }

    pub(crate) fn panel_view(&self) -> MenuPanelView {
        self.revision.get();
        let port = self.port();
        let hooks = self.hooks();
        self.menu.with(|menu| {
            let Some(menu) = menu.as_ref() else {
                return MenuPanelView {
                    open: false,
                    fixed_heading: None,
                    matchup: None,
                    kicker: None,
                    state: None,
                    score: None,
                    focus: None,
                    channel_page: 0,
                    rows: Vec::new(),
                    hint: None,
                    back: false,
                };
            };
            if let Target::Sports(panel) = &menu.target {
                return self.sports_view(menu, panel);
            }
            let fixed_heading = if menu.rows.first() == Some(&Row::Heading(Heading::PlaylistOrder))
            {
                None
            } else {
                match menu.target {
                    Target::Channel { .. } => Some(self.heading_text(menu, Heading::Channel)),
                    Target::Group(_) => Some(self.heading_text(menu, Heading::Group)),
                    Target::Program { .. } | Target::Sports(_) => None,
                }
            };
            let playlists = if self.is_playlist_menu(menu) {
                port.playlists()
            } else {
                Vec::new()
            };
            let schedule = port.schedule();
            let channel = self.menu_channel(&menu.target);
            let rows = menu
                .rows
                .iter()
                .map(|row| match *row {
                    Row::Heading(h) => MenuRowView {
                        key: MenuRowKey::Heading(h),
                        item: None,
                        is_heading: true,
                        enabled: false,
                        title: self.heading_text(menu, h),
                        subtitle: String::new(),
                        wraps: false,
                        playlist_checked: None,
                        info: false,
                        well: None,
                        tag: None,
                    },
                    Row::Info(index) => MenuRowView {
                        key: MenuRowKey::Info(index),
                        item: None,
                        is_heading: false,
                        enabled: false,
                        title: String::new(),
                        subtitle: String::new(),
                        wraps: false,
                        playlist_checked: None,
                        info: true,
                        well: None,
                        tag: None,
                    },
                    Row::Action { item, enabled } => {
                        let (title, playlist_checked) = if let MenuItem::TogglePlaylist(id) = item {
                            let pl = playlists.iter().find(|p| p.id == id);
                            (
                                pl.map(|p| p.name.clone()).unwrap_or_default(),
                                pl.map(|p| p.policy.enabled),
                            )
                        } else {
                            let favorite = item == MenuItem::ToggleFavorite
                                && channel.is_some_and(|ch| (hooks.is_favorite)(ch));
                            let reading = self.block_reading(&menu.list, item, channel);
                            let blocked = reading == BlockReading::Blocked;
                            let t = if let Some(pref) = self.preference_label(item, &menu.list) {
                                pref
                            } else {
                                match (item, &menu.target) {
                                    (MenuItem::WatchInNewWindow, Target::Channel { .. }) => {
                                        tr("Open in new window")
                                    }
                                    (MenuItem::BlockChannel, _)
                                        if reading == BlockReading::ByGroup =>
                                    {
                                        tr("Blocked by group")
                                    }
                                    _ => label(item, favorite, blocked),
                                }
                                .to_owned()
                            };
                            (t, None)
                        };
                        let subtitle = if let Target::Channel { program, .. } = menu.target
                            && matches!(
                                item,
                                MenuItem::RecordNow
                                    | MenuItem::CancelRecording
                                    | MenuItem::StopRecording
                            )
                            && let Some(ch) = channel
                        {
                            self.timed_listing(
                                menu,
                                port.listing_text(&*schedule, ch, program),
                                program,
                            )
                        } else {
                            String::new()
                        };
                        let wraps = matches!(
                            item,
                            MenuItem::SortGroups
                                | MenuItem::SortChannels
                                | MenuItem::ShowFavoritesOnly
                                | MenuItem::GroupExternalPlayer
                                | MenuItem::GroupEpgOffset
                        );
                        MenuRowView {
                            key: MenuRowKey::Action(item),
                            item: Some(item),
                            is_heading: false,
                            enabled,
                            title,
                            subtitle,
                            wraps,
                            playlist_checked,
                            info: false,
                            well: None,
                            tag: None,
                        }
                    }
                })
                .collect();
            MenuPanelView {
                open: true,
                fixed_heading,
                matchup: None,
                kicker: None,
                state: None,
                score: None,
                focus: Some(menu.focus),
                channel_page: 0,
                rows,
                hint: None,
                back: false,
            }
        })
    }

    /// A Sports panel's rows, with the text its source supplies.
    fn sports_view(&self, menu: &Menu, panel: &Panel) -> MenuPanelView {
        let source = (self.hooks().sports_rows)(panel).unwrap_or_default();
        let rows: Vec<_> = menu
            .rows
            .iter()
            .map(|row| {
                let line = panel_line(&source, row).cloned().unwrap_or_default();
                let (key, item, is_heading, enabled, title) = match *row {
                    Row::Heading(heading) => (
                        MenuRowKey::Heading(heading),
                        None,
                        true,
                        false,
                        sports_heading(heading).to_owned(),
                    ),
                    Row::Info(index) => (MenuRowKey::Info(index), None, false, false, line.title),
                    Row::Action { item, enabled } => (
                        MenuRowKey::Action(item),
                        Some(item),
                        false,
                        enabled,
                        line.title,
                    ),
                };
                MenuRowView {
                    key,
                    item,
                    is_heading,
                    enabled,
                    title,
                    subtitle: line.subtitle,
                    wraps: line.wraps || matches!(row, Row::Heading(Heading::NotSure)),
                    playlist_checked: None,
                    info: matches!(row, Row::Info(_)),
                    well: line.well,
                    tag: line.tag,
                }
            })
            .collect();
        let hint = menu
            .rows
            .get(menu.focus)
            .filter(|row| matches!(row, Row::Action { enabled: true, .. }))
            .and_then(|row| panel_line(&source, row))
            .and_then(|line| line.hint.clone())
            .unwrap_or_else(|| tr("OK to choose · Back to close").to_owned());
        MenuPanelView {
            open: true,
            fixed_heading: Some(source.title),
            matchup: source.matchup,
            kicker: (!source.kicker.is_empty()).then_some(source.kicker),
            state: source.state,
            score: source.score,
            focus: Some(menu.focus),
            channel_page: match panel {
                Panel::Game { channel_page, .. } => *channel_page,
                _ => 0,
            },
            rows,
            hint: Some(hint),
            back: true,
        }
    }

    pub(crate) fn description_view(&self) -> Option<DescriptionView> {
        self.revision.get();
        let origin = self.description.get()?;
        let port = self.port();
        let hooks = self.hooks();
        let schedule = port.schedule();
        let program = origin_program(&*schedule, origin);
        let (now, _, entry, _, _) = (hooks.guide_context)();
        let in_history = entry == iptv_presentation::lists::RECENT;
        let can_record = self.surface == 0 && (hooks.recording_details_can_record)(origin, now);
        Some(DescriptionView {
            title: crate::kit::listing_labels::history_title(
                port.listing_text(&*schedule, origin.channel, program),
                in_history,
            ),
            subtitle: format!(
                "{} · {}–{}",
                history_channel(schedule.channel_name(origin.channel), in_history),
                (hooks.clock_text)(program.start),
                (hooks.clock_text)(program.end),
            ),
            body: (hooks.program_description)(&*schedule, origin.channel, program)
                .unwrap_or_default(),
            can_record,
        })
    }

    pub(crate) fn perform(&self, item: MenuItem, activation: MenuActivation) {
        if activation.0 {
            self.row_context(item);
            return;
        }
        if self.reopen_if_program_changed(item) {
            return;
        }
        self.sync_rows();
        if let Some((panel, _)) = self.sports_panel() {
            self.perform_sports(panel, item);
            return;
        }
        let Some((target, list, offset, playing_context)) = self.menu.with(|menu| {
            let menu = menu.as_ref()?;
            menu.rows
                .contains(&Row::Action {
                    item,
                    enabled: true,
                })
                .then(|| {
                    (
                        menu.target.clone(),
                        menu.list.clone(),
                        menu.group_offset,
                        menu.playing_context,
                    )
                })
        }) else {
            return;
        };
        let port = self.port();
        let hooks = self.hooks();
        let playlist_order = match item {
            MenuItem::PlaylistOrderAdded => Some("added"),
            MenuItem::PlaylistOrderByName => Some("name"),
            MenuItem::PlaylistOrderManual => Some("manual"),
            _ => None,
        };
        if let Some(value) = playlist_order {
            self.menu.set(None);
            let port_save = Rc::clone(&port);
            (hooks.settings_guarded)(Box::new(move || {
                if let Err(error) = port_save.save_playlist_sort(value) {
                    notify_save_error(&*port_save, error);
                }
            }));
            return;
        }
        if let MenuItem::TogglePlaylist(id) = item {
            self.menu.update(|menu| {
                if let Some(menu) = menu {
                    menu.focus_on(item);
                }
            });
            let port_save = Rc::clone(&port);
            let tasks = self.tasks();
            let notices = self.notices();
            guard_playlist_action(
                id,
                move || port.playlists(),
                &*hooks.settings_guarded,
                move || {
                    let fut = port_save.toggle_playlist_enabled(id);
                    tasks.spawn(Box::pin(async move {
                        if let Err(locked) = fut.await {
                            if locked {
                                notify_save_error(
                                    &*port_save,
                                    iptv_runtime::model::SaveError::ParentalLocked,
                                );
                            } else {
                                notices.notify(StoreNotice::ChangeSaveFailed);
                            }
                        }
                    }));
                },
            );
            return;
        }
        if offset.is_some() && item != MenuItem::SaveEpgOffset {
            self.menu.update(|menu| {
                if let Some(menu) = menu {
                    match item {
                        MenuItem::DecreaseEpgOffset => menu.step_group_offset(-1),
                        MenuItem::IncreaseEpgOffset => menu.step_group_offset(1),
                        MenuItem::ResetEpgOffset => menu.group_offset = Some(0),
                        _ => {}
                    }
                }
            });
            return;
        }
        let parent = matches!(
            item,
            MenuItem::ProgramActions | MenuItem::GroupSettings | MenuItem::GroupEpgOffset
        )
        .then(|| self.menu.get_untracked())
        .flatten()
        .map(|mut parent| {
            parent.focus_on(item);
            parent
        });
        self.menu.set(None);
        let scope = list
            .resolve(&*port.schedule())
            .and_then(|_| self.channel_scope(&list));
        let one_list = self.all_favorites(&list)
            && matches!(
                item,
                MenuItem::ReorderChannels
                    | MenuItem::RemoveMissingFavorites
                    | MenuItem::DismissMissingFavorites
            );
        if matches!(target, Target::Group(_))
            && scope.is_none()
            && item != MenuItem::ReorderPlaylists
            && !one_list
        {
            return;
        }
        let channel = self.menu_channel(&target);
        if channel.is_none() && !matches!(target, Target::Group(_)) {
            return;
        }
        self.dispatch(
            item,
            target,
            list,
            scope,
            channel,
            offset,
            playing_context,
            parent,
        );
    }

    /// A press on an action for the program a menu opened on, after the guide
    /// moved off that program: nothing runs, and the same kind of menu opens on
    /// what is on now, so the viewer sees why. Read before [`Self::sync_rows`],
    /// which drops the pressed row.
    fn reopen_if_program_changed(&self, item: MenuItem) -> bool {
        use MenuItem::*;
        let Some(menu) = self.menu.get_untracked() else {
            return false;
        };
        let (program, offset) = match (&menu.target, item) {
            (
                Target::Program {
                    program, offset, ..
                },
                StartFromBeginning | Record | StopRecording | CancelRecording | Description,
            )
            | (
                Target::Channel {
                    program, offset, ..
                },
                ProgramActions | RecordNow | StopRecording | CancelRecording,
            ) => (*program, *offset),
            _ => return false,
        };
        let offered = menu.rows.contains(&Row::Action {
            item,
            enabled: true,
        });
        // Under another catalog the channel key may name another source's
        // channel: `sync_rows` closes that menu.
        let catalog = self.catalog();
        if !offered || self.menu_catalog.with(|opened| *opened != Some(catalog)) {
            return false;
        }
        let Some(origin) = self.program_origin(&menu.target) else {
            return false;
        };
        if self.still_on(&*self.port().schedule(), origin, program, offset) {
            return false;
        }
        let open = if matches!(menu.target, Target::Program { .. }) {
            Self::open_program_at
        } else {
            Self::open_channel_at
        };
        open(
            self,
            origin.channel,
            origin.program_start,
            menu.list,
            menu.playing_context,
        );
        self.menu.update(|open| {
            if let Some(open) = open {
                open.parent = menu.parent;
            }
        });
        true
    }

    fn perform_sports(&self, panel: Panel, item: MenuItem) {
        let MenuItem::Sports(choice) = item else {
            return;
        };
        let offered = self.menu.with(|menu| {
            menu.as_ref().is_some_and(|menu| {
                menu.rows.contains(&Row::Action {
                    item,
                    enabled: true,
                })
            })
        });
        if !offered {
            return;
        }
        self.menu.update(|menu| {
            if let Some(menu) = menu {
                menu.focus_on(item);
            }
        });
        let parent = self.menu.get_untracked();
        match (self.hooks().sports_choose)(&panel, choice) {
            PanelOutcome::Close => self.close_silent(),
            PanelOutcome::Stay => self.sync_rows(),
            PanelOutcome::Back => {
                if let Some(parent) = parent.and_then(|menu| menu.parent) {
                    if let Some(parent) = self.refresh_menu(*parent) {
                        self.show_menu(parent);
                    } else {
                        self.close_silent();
                    }
                } else {
                    self.back();
                }
            }
            PanelOutcome::ChangeChannelPage(next, first) => {
                if let Some(rows) = (self.hooks().sports_rows)(&next)
                    && let Some(mut menu) = parent
                {
                    menu.target = Target::Sports(next);
                    menu.replace_rows(rows.rows.into_iter().map(|(row, _)| row).collect());
                    if let Some(first) = first {
                        menu.focus_on(MenuItem::Sports(first));
                    }
                    self.menu.set(Some(menu));
                }
            }
            PanelOutcome::Open(next) => {
                let Some(rows) = (self.hooks().sports_rows)(&next) else {
                    return;
                };
                let mut menu = sports_menu(next, rows);
                menu.parent = parent.map(Box::new);
                self.show_menu(menu);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &self,
        item: MenuItem,
        target: Target,
        list: ListId,
        scope: Option<(SourceId, Kind)>,
        channel: Option<usize>,
        offset: Option<i32>,
        playing_context: bool,
        parent: Option<Menu>,
    ) {
        let port = self.port();
        let hooks = self.hooks();
        if item == MenuItem::ProgramActions {
            let Some(origin) = self.program_origin(&target) else {
                return;
            };
            if !matches!(target, Target::Channel { .. }) {
                return;
            }
            self.open_program_at(origin.channel, origin.program_start, list, playing_context);
            self.menu.update(|menu| {
                if let Some(menu) = menu {
                    menu.parent = parent.map(Box::new);
                }
            });
            return;
        }
        if let Target::Channel { .. } = target
            && matches!(
                item,
                MenuItem::RecordNow | MenuItem::CancelRecording | MenuItem::StopRecording
            )
        {
            let Some(origin) = self.program_origin(&target) else {
                return;
            };
            // The recording changed under the menu: show what it offers now.
            if !(hooks.recording_action)(MenuRecordingAction::PerformChannel(origin, item)) {
                self.open_channel_at(origin.channel, origin.program_start, list, playing_context);
            }
            return;
        }
        match item {
            MenuItem::ChannelActions => {
                if let Some(origin) = self.program_origin(&target) {
                    self.open_channel_at(
                        origin.channel,
                        origin.program_start,
                        list,
                        playing_context,
                    );
                }
            }
            MenuItem::BlockChannel | MenuItem::BlockGroup => {
                let BlockToggle::Set { blocked } =
                    self.block_reading(&list, item, channel).toggle()
                else {
                    self.notices().notify(StoreNotice::ChannelBlockedByGroup);
                    return;
                };
                if let Some(t) = self.block_target(item, channel, scope.as_ref()) {
                    let kind = if item == MenuItem::BlockGroup {
                        BlockKind::Group
                    } else {
                        BlockKind::Channel
                    };
                    (hooks.organization_action)(MenuOrgAction::SetBlock {
                        source: SourceId(t.source),
                        kind,
                        id: t.id,
                        blocked,
                    });
                }
            }
            MenuItem::ProtectChannel | MenuItem::ProtectGroup => {
                if let Some(t) = self.block_target(item, channel, scope.as_ref()) {
                    (hooks.parental_block)(t);
                }
            }
            MenuItem::ManageParentalBlocks => (hooks.parental_manage)(),
            MenuItem::ReorderChannels if scope.is_none() && self.all_favorites(&list) => {
                let focus = channel.and_then(|ch| port.schedule().channel_key(ch));
                (hooks.organization_action)(MenuOrgAction::OpenContextReorder {
                    scope: Scope::AllFavorites,
                    focus,
                    list,
                });
            }
            MenuItem::RemoveMissingFavorites => (hooks.missing_favorites_confirm)(),
            MenuItem::DismissMissingFavorites => (hooks.missing_favorites_dismiss)(),
            MenuItem::ReorderChannels => {
                if let Some((source, kind)) = scope {
                    let focus = channel
                        .and_then(|ch| (hooks.live_target)(ch))
                        .filter(|t| t.source == source.0)
                        .map(|t| t.id);
                    (hooks.organization_action)(MenuOrgAction::OpenContextReorder {
                        scope: Scope::Playlist(source, kind),
                        focus,
                        list,
                    });
                }
            }
            MenuItem::ManageBlocked | MenuItem::ManageHidden => {
                let mode = if item == MenuItem::ManageBlocked {
                    Mode::Blocking
                } else {
                    Mode::Visibility
                };
                if let Some(channel) = channel {
                    self.open_channel_editor(channel, mode, scope);
                } else if let Some((source, kind)) = scope {
                    (hooks.organization_action)(MenuOrgAction::OpenMode {
                        source,
                        kind,
                        focus: None,
                        mode,
                    });
                }
            }
            MenuItem::Record
            | MenuItem::StopRecording
            | MenuItem::CancelRecording
            | MenuItem::Description
            | MenuItem::StartFromBeginning => {
                if let Some(origin) = self.program_origin(&target) {
                    match item {
                        MenuItem::Record => {
                            (hooks.recording_action)(MenuRecordingAction::RecordOrigin(origin));
                        }
                        MenuItem::StopRecording | MenuItem::CancelRecording => {
                            (hooks.recording_action)(MenuRecordingAction::PerformChannel(
                                origin, item,
                            ));
                        }
                        MenuItem::Description => {
                            // The program menu captured this airing in open_program_at.
                            self.description.set(Some(origin));
                        }
                        MenuItem::StartFromBeginning => {
                            let schedule = port.schedule();
                            let (now, _, _, _, _) = (hooks.guide_context)();
                            let program = origin_program(&*schedule, origin);
                            if program.can_replay(now, schedule.catchup_days(origin.channel))
                                && (hooks.allow_guide_channel)(origin.channel)
                            {
                                (hooks.select_archive)(
                                    list,
                                    origin.channel,
                                    program,
                                    playing_context,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            MenuItem::WatchInNewWindow => {
                if let Some(channel) = channel {
                    (hooks.open_player_window)(channel);
                }
            }
            MenuItem::ManageFavorites => (hooks.open_favorites_editor)(&list, channel),
            MenuItem::Search => (hooks.open_search)(),
            MenuItem::Settings => (hooks.open_settings)(),
            MenuItem::ToggleFavorite => {
                if let Some(channel) = channel {
                    port.toggle_favorite(channel);
                }
            }
            MenuItem::RenameChannel => {
                if let Some(channel) = channel
                    && let Some(id) = (hooks.stored_channel)(channel)
                {
                    (hooks.organization_action)(MenuOrgAction::RenameChannel {
                        channel: id,
                        name: history_channel(
                            port.schedule().channel_name(channel),
                            list == ListId::Recent,
                        ),
                    });
                }
            }
            MenuItem::ResetChannelName => {
                if let Some(channel) = channel
                    && port.schedule().channel_name_overridden(channel)
                    && let Some(id) = (hooks.stored_channel)(channel)
                    && let (Some(source), Some(incarnation)) = (id.source, id.incarnation())
                {
                    let source = SourceId(source);
                    let fut = port.reset_channel_name(source, incarnation.to_owned(), id.content);
                    self.spawn_org_save(source, fut);
                }
            }
            MenuItem::HideChannel => {
                if let Some(t) = channel.and_then(|ch| (hooks.live_target)(ch)) {
                    let source = SourceId(t.source);
                    let fut = port.hide_channel(source, t.id);
                    self.spawn_org_save(source, fut);
                }
            }
            MenuItem::CreateGroup => {
                if let Some(source) = self.management_source(&list, scope.as_ref()) {
                    (hooks.open_custom_group_create)(source);
                }
            }
            MenuItem::CopyChannels => {
                if let Some((source, channels)) = self.copy_scope(&list, scope.as_ref()) {
                    (hooks.open_custom_group_copy)(source, channels);
                }
            }
            MenuItem::ChannelOptions => {
                if let Some(channel) = channel {
                    self.open_channel_editor(channel, Mode::Options, scope);
                }
            }
            MenuItem::SortChannels => {
                if let Some((source, kind)) = scope {
                    (hooks.organization_action)(MenuOrgAction::OpenSort {
                        source,
                        kind,
                        list: Some(list),
                    });
                }
            }
            MenuItem::GroupOptions => {
                self.show_group_options(list, GroupMenuEntry::Program);
            }
            MenuItem::GroupSettings => self.open_group_settings(list, parent),
            MenuItem::ShowFavoritesOnly
            | MenuItem::GroupExternalPlayer
            | MenuItem::StopExternalPlayer
            | MenuItem::SaveEpgOffset => {
                if let Some(t) = group_target(scope.as_ref()) {
                    let current = self.list_preferences(&list);
                    let preference = match (item, offset) {
                        (MenuItem::ShowFavoritesOnly, _) => {
                            GroupPreference::FavoritesOnly(!current.favorites_only)
                        }
                        (MenuItem::GroupExternalPlayer, _) => {
                            GroupPreference::ExternalPlayer(!current.external_player)
                        }
                        (MenuItem::StopExternalPlayer, _) => GroupPreference::ExternalPlayer(false),
                        (MenuItem::SaveEpgOffset, Some(offset)) => {
                            GroupPreference::EpgOffsetMinutes(offset)
                        }
                        _ => return,
                    };
                    let source = SourceId(t.source);
                    let fut = port.set_group_preference(source, t.id, preference);
                    self.spawn_org_save(source, fut);
                }
            }
            MenuItem::GroupEpgOffset => {
                let minutes = self.list_preferences(&list).epg_offset_minutes;
                let mut menu = group_offset_menu(list, minutes);
                menu.parent = parent.map(Box::new);
                self.show_menu(menu);
            }
            MenuItem::ReorderPlaylists => {
                let preferred = heading_playlist(&list);
                let org = Rc::clone(&hooks.organization_action);
                (hooks.settings_guarded)(Box::new(move || {
                    org(MenuOrgAction::OpenPlaylistReorder(preferred));
                }));
            }
            MenuItem::RenameGroup => {
                if let Some(t) = group_target(scope.as_ref()) {
                    let source = SourceId(t.source);
                    let Some(incarnation) = self.menu_source_incarnation.with(|slot| {
                        slot.as_ref()
                            .filter(|(id, _)| *id == source)
                            .map(|(_, incarnation)| incarnation.clone())
                    }) else {
                        self.notices().notify(StoreNotice::ChangeSaveFailed);
                        return;
                    };
                    (hooks.organization_action)(MenuOrgAction::RenameGroup {
                        source,
                        incarnation,
                        id: t.id,
                    });
                }
            }
            MenuItem::ResetGroupName => {
                if let Some(t) = group_target(scope.as_ref()) {
                    let source = SourceId(t.source);
                    let Some(incarnation) = self.menu_source_incarnation.with(|slot| {
                        slot.as_ref()
                            .filter(|(id, _)| *id == source)
                            .map(|(_, incarnation)| incarnation.clone())
                    }) else {
                        self.notices().notify(StoreNotice::ChangeSaveFailed);
                        return;
                    };
                    let fut = port.reset_group_name(source, incarnation, t.id);
                    self.spawn_org_save(source, fut);
                }
            }
            MenuItem::SortGroups | MenuItem::ReorderGroups | MenuItem::ManageGroups => {
                if let Some((source, _)) = scope.as_ref() {
                    let focus = group_target(scope.as_ref()).map(|t| t.id);
                    match item {
                        MenuItem::SortGroups => {
                            (hooks.organization_action)(MenuOrgAction::OpenSort {
                                source: *source,
                                kind: Kind::Groups,
                                list: Some(list),
                            });
                        }
                        MenuItem::ReorderGroups => {
                            (hooks.organization_action)(MenuOrgAction::OpenGroupReorder {
                                source: *source,
                                focus,
                                list,
                            });
                        }
                        _ => {
                            (hooks.organization_action)(MenuOrgAction::OpenGroups {
                                source: *source,
                                focus,
                            });
                        }
                    }
                }
            }
            MenuItem::HideGroup => {
                if let Some(t) = group_target(scope.as_ref()) {
                    let source = SourceId(t.source);
                    let fut = port.hide_group(source, t.id);
                    self.spawn_org_save(source, fut);
                }
            }
            MenuItem::AssignEpg => {
                if let Some(channel) = channel {
                    (hooks.open_guide_assign)(channel);
                }
            }
            other => {
                log::info!("iptv menu {other:?} not implemented yet");
            }
        }
    }

    fn open_channel_editor(&self, channel: usize, mode: Mode, scope: Option<(SourceId, Kind)>) {
        let hooks = self.hooks();
        let Some(target) = (hooks.live_target)(channel) else {
            return;
        };
        let scope = scope.filter(|(source, _)| source.0 == target.source);
        let (source, kind) = match scope {
            Some(scope) => scope,
            None if mode == Mode::Options => (SourceId(target.source), Kind::Channels),
            None => return,
        };
        (hooks.organization_action)(MenuOrgAction::OpenMode {
            source,
            kind,
            focus: Some(target.id),
            mode,
        });
    }
}

fn sports_menu(panel: Panel, rows: PanelRows) -> Menu {
    let mut menu = Menu::new(
        rows.rows.into_iter().map(|(row, _)| row).collect(),
        Target::Sports(panel),
        ListId::All,
    );
    if let Some(initial) = rows.initial {
        menu.focus_on(MenuItem::Sports(initial));
    }
    menu
}

fn remove_shifted_parent(menu: &mut Menu, shifted: &impl Fn(&Menu) -> bool) -> bool {
    let Some(parent) = menu.parent.as_mut() else {
        return false;
    };
    if shifted(parent) {
        menu.parent = parent.parent.take();
        true
    } else {
        remove_shifted_parent(parent, shifted)
    }
}

fn playlist_order_rows() -> Vec<Row> {
    vec![
        Row::Heading(Heading::PlaylistOrder),
        Row::Action {
            item: MenuItem::PlaylistOrderAdded,
            enabled: true,
        },
        Row::Action {
            item: MenuItem::PlaylistOrderByName,
            enabled: true,
        },
        Row::Action {
            item: MenuItem::PlaylistOrderManual,
            enabled: true,
        },
    ]
}

fn external_player_reset_rows() -> Vec<Row> {
    vec![Row::Action {
        item: MenuItem::StopExternalPlayer,
        enabled: true,
    }]
}

fn notify_save_error(port: &dyn MenuPort, error: iptv_runtime::model::SaveError) {
    port.notify_raw(&crate::kit::settings_words::save_error(&error));
}

/// Test-only reads of what the window's bind steps did. They live in a
/// `#[cfg(test)]` module so the production public-function counts stay put.
#[cfg(test)]
mod bind_probe {
    use super::*;

    impl MenuStore {
        pub(crate) fn note_bind_run(&self) {
            self.bind_runs.with(|runs| *runs += 1);
        }

        pub(crate) fn bind_runs(&self) -> usize {
            self.bind_runs.with(|runs| *runs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_targets_preserve_provider_ids_and_encode_custom_groups_by_source() {
        let source = SourceId(9);
        for (scope, expected) in [
            (Kind::group_channels("generated"), "generated"),
            (
                Kind::CustomChannels(iptv_library::CustomGroupId(7)),
                "custom:7",
            ),
        ] {
            assert_eq!(
                group_target(Some(&(source, scope))),
                Some(ParentalTarget {
                    source: source.0,
                    kind: iptv_core::parental::ContentKind::Group,
                    id: expected.into(),
                })
            );
        }
        assert_eq!(group_target(Some(&(source, Kind::Favorites))), None);
        assert_eq!(group_target(None), None);
    }

    #[test]
    fn a_dismissed_sports_panel_takes_its_game_but_a_silent_closure_does_not() {
        use nsh_core::element::Root;

        let config = nsh_engine::EngineConfig::new(Root::of::<SportsDismissalFixture>());
        let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
        app.wait_for("text:Sports dismissal checks finished")
            .unwrap();
    }

    /// One step runs per pass of the effect, and what a step did is checked
    /// at the start of the next, once the window's observers have run.
    #[component]
    fn SportsDismissalFixture() -> impl IntoElement {
        use crate::stores::fakes::NoTasks;
        use crate::stores::fakes::menu::{FakeMenuPort, hooks};
        use crate::stores::surfaces::Surface;
        use iptv_core::sports::EventKey;
        use iptv_presentation::sports::PanelRows;
        use std::cell::Cell;

        struct Quiet;
        impl NoticePort for Quiet {
            fn notify(&self, _notice: StoreNotice) {}
        }

        let available = Rc::new(Cell::new(true));
        let has_rows = Rc::clone(&available);
        let surfaces = SurfacesStore::new();
        let store = MenuStore::new(
            0,
            FakeMenuPort::default(),
            NoTasks,
            Quiet,
            surfaces,
            MenuHooks {
                sports_rows: Rc::new(move |_| has_rows.get().then(PanelRows::default)),
                ..hooks()
            },
        );
        let game = Surface::Game(EventKey("game".into()));
        let game_panel = {
            let game = game.clone();
            move || {
                surfaces.open(game.clone());
                surfaces.open_panel_with_game(Panel::Hidden, false);
            }
        };
        let shown = move || store.is_menu_open() && store.sports_panel().is_some();
        let kept = {
            let game = game.clone();
            move || surfaces.contains_untracked(&game)
        };
        type Step = (Box<dyn Fn()>, Box<dyn Fn()>);
        let mut steps: Vec<Step> = Vec::new();
        let mut step = |act: Box<dyn Fn()>, verify: Box<dyn Fn()>| steps.push((act, verify));

        // An action taken in the panel: the game stays.
        step(
            Box::new(game_panel.clone()),
            Box::new(move || assert!(shown())),
        );
        step(
            Box::new(move || store.close_silent()),
            Box::new({
                let kept = kept.clone();
                move || {
                    assert!(!store.is_menu_open() && surfaces.panel_untracked().is_none());
                    assert!(kept(), "an action keeps the game");
                    surfaces.close_game();
                }
            }),
        );
        // Dismissed by Back, by closing, and by the menu key: the game goes.
        let dismissals: [fn(&MenuStore); 3] = [
            |store| store.back(),
            |store| store.close(),
            |store| store.key_menu(Action::ShowMenu),
        ];
        for dismiss in dismissals {
            step(
                Box::new(game_panel.clone()),
                Box::new(move || assert!(shown())),
            );
            step(
                Box::new(move || dismiss(&store)),
                Box::new({
                    let kept = kept.clone();
                    move || {
                        assert!(!store.is_menu_open());
                        assert!(!kept(), "dismissing the panel leaves the game");
                    }
                }),
            );
        }
        // Its rows going away is a dismissal too.
        step(
            Box::new(game_panel.clone()),
            Box::new(move || assert!(shown())),
        );
        step(
            Box::new({
                let available = Rc::clone(&available);
                move || {
                    available.set(false);
                    store.sync_rows();
                }
            }),
            Box::new({
                let available = Rc::clone(&available);
                move || {
                    assert!(!store.is_menu_open() && !kept());
                    available.set(true);
                }
            }),
        );
        // A panel with no game closes alone: the hub it was opened in stays.
        step(
            Box::new(move || {
                surfaces.open(Surface::Sports);
                store.open_sports(Panel::Hidden, false);
            }),
            Box::new(move || assert!(shown())),
        );
        step(
            Box::new(move || store.back()),
            Box::new(move || {
                assert!(!store.is_menu_open());
                assert!(surfaces.contains_untracked(&Surface::Sports));
            }),
        );
        // The list says the panel is closed: the menu follows it.
        step(
            Box::new(move || {
                store.open_sports(Panel::Hidden, false);
            }),
            Box::new(move || assert!(shown())),
        );
        step(
            Box::new(move || surfaces.close_panel_alone()),
            Box::new(move || assert!(!store.is_menu_open())),
        );
        // A panel whose rows are gone is not shown, and leaves nothing open.
        step(
            Box::new({
                let available = Rc::clone(&available);
                move || {
                    available.set(false);
                    store.open_sports(Panel::Hidden, false);
                }
            }),
            Box::new(move || {
                assert!(!store.is_menu_open() && surfaces.panel_untracked().is_none());
            }),
        );

        let done = signal(false);
        let count = steps.len();
        let turn = signal(0_usize);
        effect(move || {
            let n = turn.get();
            untracked(|| {
                if n > 0 {
                    (steps[n - 1].1)();
                }
                if n < count {
                    (steps[n].0)();
                    turn.set(n + 1);
                } else {
                    done.set(true);
                }
            });
        });
        view().child(text(move || {
            if done.get() {
                "Sports dismissal checks finished"
            } else {
                "Sports dismissal checks running"
            }
        }))
    }

    #[test]
    fn catch_up_is_available_only_on_the_primary_surface() {
        assert!(implemented(MenuItem::StartFromBeginning, 0));
        for surface in 1..5 {
            assert!(!implemented(MenuItem::StartFromBeginning, surface));
            assert!(implemented(MenuItem::Description, surface));
        }
    }
}
