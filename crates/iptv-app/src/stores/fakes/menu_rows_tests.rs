//! Recorded baseline of every menu's rows (label, order, heading/action,
//! enabled, focused row at open) across the situations that change them,
//! plus the desktop application menu bar (`shell/desktop.rs`).
//!
//! Expected rows are written out verbatim in this test (never generated from
//! the code under test) as a baseline for round two's menu pilot (step M).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Mutex;
use std::task::{Context, Waker};

use iptv_core::guide::{GroupName, Listing, Program, Schedule};
use iptv_core::organization::{Block, BlockKind, GroupPreference};
use iptv_library::{Playlist, SourceId};
use iptv_presentation::lists::{ALL, FAVORITES, ListId};
use iptv_presentation::menu::{MenuItem, Origin};
use iptv_providers::model::SourceKind;
use iptv_runtime::model::SaveError;
use nsh_core::element::Root;
use nsh_core::prelude::*;

use super::{NoTasks, menu};
use crate::stores::{
    menu::{MenuHooks, MenuPort, MenuStore},
    ports::{BoxFuture, NoticePort, StoreNotice, TaskPort},
};

#[derive(Clone, Copy, Default)]
enum CatalogReply {
    #[default]
    Pending,
    Reordered,
    ChannelRemoved,
    GroupRemoved,
    PlaylistRemoved,
    ProgramReplaced,
    ProgramExtended,
}

/// Fixed synthetic schedule with 3 channels in 1 named group (`Sports`) and
/// 3 programs per channel at `now = 90`:
/// - `[0, 60)`: ended (`"Past News"`)
/// - `[60, 120)`: live (`"Live Match"`)
/// - `[120, 180)`: upcoming (`"Late Show"`)
struct FixedSchedule {
    catchup_days: u8,
    group_overridden: bool,
    reply: CatalogReply,
    /// How every channel is blocked, and whether the group is.
    channel_block: Block,
    group_blocked: bool,
}

impl Schedule for FixedSchedule {
    fn channel_count(&self) -> usize {
        if matches!(self.reply, CatalogReply::ChannelRemoved) {
            2
        } else {
            3
        }
    }

    fn group_count(&self) -> usize {
        usize::from(!matches!(self.reply, CatalogReply::GroupRemoved))
    }

    fn group_start(&self, _group: usize) -> usize {
        0
    }

    fn group_name_overridden(&self, _group: usize) -> bool {
        self.group_overridden || matches!(self.reply, CatalogReply::Reordered)
    }

    fn channel_block(&self, _channel: usize) -> Block {
        self.channel_block
    }

    fn group_blocked(&self, _group: usize) -> bool {
        self.group_blocked
    }

    fn program_at(&self, _channel: usize, minute: i32) -> Program {
        if matches!(self.reply, CatalogReply::ProgramReplaced) {
            return Program {
                start: -60,
                end: 180,
            };
        }
        // Same start, different airing.
        if matches!(self.reply, CatalogReply::ProgramExtended) && minute >= 60 {
            return Program {
                start: 60,
                end: 180,
            };
        }
        if minute < 60 {
            Program { start: 0, end: 60 }
        } else if minute < 120 {
            Program {
                start: 60,
                end: 120,
            }
        } else {
            Program {
                start: 120,
                end: 180,
            }
        }
    }

    fn programs_between(&self, _channel: usize, _from: i32, _minutes: i32) -> Vec<Program> {
        vec![
            Program { start: 0, end: 60 },
            Program {
                start: 60,
                end: 120,
            },
            Program {
                start: 120,
                end: 180,
            },
        ]
    }

    fn catchup_days(&self, _channel: usize) -> u8 {
        self.catchup_days
    }

    fn channel_name(&self, channel: usize) -> String {
        let key = self.channel_key(channel).unwrap_or_default();
        format!("Channel {}", key.trim_start_matches("ch-"))
    }

    fn channel_key(&self, channel: usize) -> Option<String> {
        let ids: &[usize] = match self.reply {
            CatalogReply::Reordered => &[3, 2, 1],
            CatalogReply::ChannelRemoved => &[2, 3],
            _ => &[1, 2, 3],
        };
        ids.get(channel).map(|id| format!("ch-{id}"))
    }

    fn group_label(&self, _group: usize) -> GroupName {
        GroupName::Named("Sports".to_owned())
    }

    fn listing(&self, _channel: usize, program: Program) -> Option<Listing> {
        let title = match program.start {
            0 => "Past News",
            60 => "Live Match",
            _ => "Late Show",
        };
        Some(Listing::Title(title.to_owned()))
    }
}

#[derive(Clone)]
struct RecordedMenuPort {
    catchup_days: u8,
    group_overridden: bool,
    playlists: Vec<Playlist>,
    combined_active: bool,
    visible_favorite_count: usize,
    missing_favorites_empty: bool,
    playlists_by_hand: bool,
    playlist_sort_choice: &'static str,
    player_popups_supported: bool,
    external_player_supported: bool,
    external_player_available: bool,
    log: Rc<RefCell<Vec<String>>>,
    reply: Rc<Cell<CatalogReply>>,
    live_playlists: Option<Rc<RefCell<Vec<Playlist>>>>,
    channel_block: Block,
    group_blocked: bool,
}

impl Default for RecordedMenuPort {
    fn default() -> Self {
        Self {
            catchup_days: 0,
            group_overridden: false,
            playlists: vec![playlist(1, "Alpha"), playlist(2, "Beta")],
            combined_active: true,
            visible_favorite_count: 3,
            missing_favorites_empty: true,
            playlists_by_hand: false,
            playlist_sort_choice: "added",
            player_popups_supported: false,
            external_player_supported: false,
            external_player_available: false,
            log: Rc::new(RefCell::new(Vec::new())),
            reply: Rc::default(),
            live_playlists: None,
            channel_block: Block::None,
            group_blocked: false,
        }
    }
}

impl MenuPort for RecordedMenuPort {
    fn schedule(&self) -> Rc<dyn Schedule> {
        Rc::new(FixedSchedule {
            catchup_days: self.catchup_days,
            group_overridden: self.group_overridden,
            reply: self.reply.get(),
            channel_block: self.channel_block,
            group_blocked: self.group_blocked,
        })
    }

    fn playlists(&self) -> Vec<Playlist> {
        let source = self
            .live_playlists
            .as_ref()
            .map(|live| live.borrow().clone())
            .unwrap_or_else(|| self.playlists.clone());
        source
            .into_iter()
            .filter(|playlist| {
                playlist.id != SourceId(1)
                    || !matches!(self.reply.get(), CatalogReply::PlaylistRemoved)
            })
            .collect()
    }

    fn combined_active(&self) -> bool {
        self.combined_active
    }

    fn combined_owner(&self, key: &str) -> Option<(SourceId, String)> {
        if key == "Sports" {
            Some((SourceId(1), "Sports".to_owned()))
        } else {
            None
        }
    }

    fn visible_favorite_count(&self) -> usize {
        self.visible_favorite_count
    }

    fn missing_favorites_empty(&self) -> bool {
        self.missing_favorites_empty
    }

    fn playlists_by_hand(&self) -> bool {
        self.playlists_by_hand
    }

    fn playlist_sort_choice(&self) -> &'static str {
        self.playlist_sort_choice
    }

    fn player_popups_supported(&self) -> bool {
        self.player_popups_supported
    }

    fn external_player_supported(&self) -> bool {
        self.external_player_supported
    }

    fn external_player_available(&self) -> bool {
        self.external_player_available || matches!(self.reply.get(), CatalogReply::Reordered)
    }

    fn toggle_favorite(&self, channel: usize) {
        self.log
            .borrow_mut()
            .push(format!("port::toggle_favorite({channel})"));
    }

    fn hide_channel(&self, _source: SourceId, _id: String) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }

    fn hide_group(&self, _source: SourceId, _id: String) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }

    fn set_group_preference(
        &self,
        source: SourceId,
        id: String,
        preference: GroupPreference,
    ) -> BoxFuture<Result<(), ()>> {
        let log = Rc::clone(&self.log);
        Box::pin(async move {
            log.borrow_mut().push(format!(
                "port::set_group_preference({source:?}, {id:?}, {preference:?})"
            ));
            Ok(())
        })
    }

    fn reset_group_name(
        &self,
        source: SourceId,
        incarnation: String,
        id: String,
    ) -> BoxFuture<Result<(), ()>> {
        let log = Rc::clone(&self.log);
        Box::pin(async move {
            log.borrow_mut().push(format!(
                "port::reset_group_name({source:?}, {incarnation:?}, {id:?})"
            ));
            Ok(())
        })
    }

    fn reset_channel_name(
        &self,
        _source: SourceId,
        _incarnation: String,
        _id: String,
    ) -> BoxFuture<Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }

    fn organization_changed(&self, source: SourceId) {
        self.log
            .borrow_mut()
            .push(format!("port::organization_changed({source:?})"));
    }

    fn listing_text(&self, schedule: &dyn Schedule, channel: usize, program: Program) -> String {
        match schedule.listing(channel, program) {
            Some(Listing::Title(t)) => t,
            _ => "No information".to_owned(),
        }
    }

    fn save_playlist_sort(&self, _value: &'static str) -> Result<(), SaveError> {
        Ok(())
    }

    fn toggle_playlist_enabled(&self, _id: SourceId) -> BoxFuture<Result<(), bool>> {
        Box::pin(async { Ok(()) })
    }

    fn notify_raw(&self, _message: &str) {}
}

struct QuietNotices;
impl NoticePort for QuietNotices {
    fn notify(&self, _notice: StoreNotice) {}
}

fn playlist(id: i64, name: &str) -> Playlist {
    Playlist {
        incarnation: "generated".into(),
        policy: Default::default(),
        id: SourceId(id),
        name: name.to_owned(),
        kind: SourceKind::M3u,
        channels: 3,
        has_movies: false,
        has_series: false,
        movies_failed: None,
        series_failed: None,
        updated_at: None,
        failed: None,
        guides: Vec::new(),
        guide_failed: false,
        user_agent: None,
        from_file: false,
        linked: false,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RecordedRow {
    is_heading: bool,
    item: Option<MenuItem>,
    label: String,
    enabled: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct RecordedMenu {
    fixed_heading: Option<String>,
    focus: Option<usize>,
    rows: Vec<RecordedRow>,
}

fn h(label: &str) -> RecordedRow {
    RecordedRow {
        is_heading: true,
        item: None,
        label: label.to_owned(),
        enabled: false,
    }
}

fn a(item: MenuItem, label: &str, enabled: bool) -> RecordedRow {
    RecordedRow {
        is_heading: false,
        item: Some(item),
        label: label.to_owned(),
        enabled,
    }
}

fn record(store: MenuStore) -> RecordedMenu {
    let view = store.panel_view();
    assert!(view.open, "expected menu to be open");
    RecordedMenu {
        fixed_heading: view.fixed_heading,
        focus: view.focus,
        rows: view
            .rows
            .into_iter()
            .map(|row| RecordedRow {
                is_heading: row.is_heading,
                item: row.item,
                label: row.title,
                enabled: row.enabled,
            })
            .collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn base_hooks(
    cursor: i32,
    list_entry: usize,
    empty: bool,
    favorite: bool,
    recording: Option<MenuItem>,
    can_open_window: bool,
    missing_banner: bool,
    shown_source: Option<SourceId>,
) -> MenuHooks {
    let mut hooks = menu::hooks();
    hooks.clock_text = Rc::new(|m| format!("{:02}:00", m / 60));
    hooks.guide_context = Rc::new(move || (90, cursor, list_entry, empty, Some(0)));
    hooks.now_minute = Rc::new(|| 90);
    hooks.is_favorite = Rc::new(move |_| favorite);
    hooks.recording_channel_action = Rc::new(move |_| recording);
    hooks.can_open_player_window = Rc::new(move |_| can_open_window);
    hooks.missing_favorites_banner = Rc::new(move || missing_banner);
    hooks.shown_source = Rc::new(move || shown_source);
    hooks.program_description = Rc::new(|_, _, _| Some("Synthetic program summary.".to_owned()));
    hooks.recording_details_can_record = Rc::new(|_, _| true);
    hooks
}

struct Case {
    name: &'static str,
    surface: usize,
    port: RecordedMenuPort,
    hooks: MenuHooks,
    open: fn(MenuStore),
    expected: RecordedMenu,
}

const GROUP_ENTRY: usize = 3; // 0 = Favorites, 1 = Recent, 2 = All, 3 = Sports

fn cases() -> Vec<Case> {
    vec![
        // 1. Program menu: live, no archive, idle recording, non-favorite, main window, TV/tablet, ALL
        Case {
            name: "program_live_no_archive_idle_tv_all",
            surface: 0,
            port: RecordedMenuPort::default(),
            hooks: base_hooks(90, ALL, false, false, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 2. Program menu: live, with archive, RecordNow, favorite, main window, desktop (can open window), ALL
        Case {
            name: "program_live_archive_record_now_favorite_desktop_all",
            surface: 0,
            port: RecordedMenuPort {
                catchup_days: 7,
                player_popups_supported: true,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                ALL,
                false,
                true,
                Some(MenuItem::RecordNow),
                true,
                false,
                None,
            ),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::WatchInNewWindow, "Watch in new window", true),
                    a(
                        MenuItem::StartFromBeginning,
                        "Play from the beginning",
                        true,
                    ),
                    a(MenuItem::Record, "Record", true),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Remove from favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 3. Program menu: live, desktop with can_open_window=false, running recording (StopRecording)
        Case {
            name: "program_live_desktop_window_disabled_recording_running",
            surface: 0,
            port: RecordedMenuPort {
                player_popups_supported: true,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                ALL,
                false,
                false,
                Some(MenuItem::StopRecording),
                false,
                false,
                None,
            ),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::WatchInNewWindow, "Watch in new window", false),
                    a(MenuItem::StopRecording, "Stop recording", true),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 4. Program menu: live, secondary player window (surface=1), desktop
        Case {
            name: "program_live_secondary_window_desktop",
            surface: 1,
            port: RecordedMenuPort {
                player_popups_supported: true,
                ..Default::default()
            },
            hooks: base_hooks(90, ALL, false, false, None, true, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 5. Program menu: ended, no archive (catchup_days=0)
        Case {
            name: "program_ended_no_archive",
            surface: 0,
            port: RecordedMenuPort {
                catchup_days: 0,
                ..Default::default()
            },
            hooks: base_hooks(30, ALL, false, false, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Past News · 00:00–01:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 6. Program menu: ended, with archive (catchup_days=7)
        Case {
            name: "program_ended_with_archive",
            surface: 0,
            port: RecordedMenuPort {
                catchup_days: 7,
                ..Default::default()
            },
            hooks: base_hooks(30, ALL, false, false, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Past News · 00:00–01:00"),
                    a(
                        MenuItem::StartFromBeginning,
                        "Play from the beginning",
                        true,
                    ),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 7. Program menu: upcoming, recording idle
        Case {
            name: "program_upcoming_idle",
            surface: 0,
            port: RecordedMenuPort::default(),
            hooks: base_hooks(150, ALL, false, false, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Late Show · 02:00–03:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 8. Program menu: upcoming, scheduled recording (CancelRecording)
        Case {
            name: "program_upcoming_scheduled_recording",
            surface: 0,
            port: RecordedMenuPort::default(),
            hooks: base_hooks(
                150,
                ALL,
                false,
                false,
                Some(MenuItem::CancelRecording),
                false,
                false,
                None,
            ),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Late Show · 02:00–03:00"),
                    a(MenuItem::CancelRecording, "Cancel recording", true),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("All channels"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", false),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 9. Program menu: live in a named group (single playlist shown_source = Some(1))
        Case {
            name: "program_live_named_group_single_playlist",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                false,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("Sports"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", true),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", true),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", true),
                    a(MenuItem::CreateGroup, "New group…", true),
                    a(MenuItem::BlockGroup, "Block group", true),
                    a(MenuItem::HideGroup, "Hide group", true),
                    a(MenuItem::GroupOptions, "Group options…", true),
                    a(MenuItem::ProtectGroup, "Protect group with PIN", true),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", true),
                ],
            },
        },
        // 10. Channel menu: main window, TV/tablet, non-favorite, recording idle
        Case {
            name: "channel_menu_tv_idle",
            surface: 0,
            port: RecordedMenuPort::default(),
            hooks: MenuHooks {
                stored_channel: Rc::new(|_| {
                    Some(iptv_search::ChannelId::in_source(
                        1,
                        "generated-source",
                        "generated-channel",
                    ))
                }),
                ..base_hooks(90, ALL, false, false, None, false, false, None)
            },
            open: |s| s.open_channel(0),
            expected: RecordedMenu {
                fixed_heading: Some("Channel 1".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::RenameChannel, "Rename channel name", true),
                    a(MenuItem::ResetChannelName, "Restore channel name", false),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ProgramActions, "More options", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 11. Channel menu: main window, desktop, favorite, RecordNow
        Case {
            name: "channel_menu_desktop_favorite_record_now",
            surface: 0,
            port: RecordedMenuPort {
                player_popups_supported: true,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                ALL,
                false,
                true,
                Some(MenuItem::RecordNow),
                true,
                false,
                None,
            ),
            open: |s| s.open_channel(0),
            expected: RecordedMenu {
                fixed_heading: Some("Channel 1".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ToggleFavorite, "Remove from favorites", true),
                    a(MenuItem::RecordNow, "Record now", true),
                    a(MenuItem::WatchInNewWindow, "Open in new window", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ProgramActions, "More options", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 12. Channel menu: secondary window (surface=1), desktop
        Case {
            name: "channel_menu_secondary_window_desktop",
            surface: 1,
            port: RecordedMenuPort {
                player_popups_supported: true,
                ..Default::default()
            },
            hooks: base_hooks(90, ALL, false, false, None, true, false, None),
            open: |s| s.open_channel(0),
            expected: RecordedMenu {
                fixed_heading: Some("Channel 1".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ProgramActions, "More options", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 13. Group options: ALL playlists (manual order off)
        Case {
            name: "group_options_all_playlists_manual_off",
            surface: 0,
            port: RecordedMenuPort {
                playlists_by_hand: false,
                ..Default::default()
            },
            hooks: base_hooks(90, ALL, false, false, None, false, false, None),
            open: |s| {
                assert!(s.open_group_options(ALL));
            },
            expected: RecordedMenu {
                fixed_heading: Some("All channels".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::TogglePlaylist(SourceId(1)), "Alpha", true),
                    a(MenuItem::TogglePlaylist(SourceId(2)), "Beta", true),
                ],
            },
        },
        // 14. Group options: ALL playlists (manual order on)
        Case {
            name: "group_options_all_playlists_manual_on",
            surface: 0,
            port: RecordedMenuPort {
                playlists_by_hand: true,
                ..Default::default()
            },
            hooks: base_hooks(90, ALL, false, false, None, false, false, None),
            open: |s| {
                assert!(s.open_group_options(ALL));
            },
            expected: RecordedMenu {
                fixed_heading: Some("All channels".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::TogglePlaylist(SourceId(1)), "Alpha", true),
                    a(MenuItem::TogglePlaylist(SourceId(2)), "Beta", true),
                    a(MenuItem::ReorderPlaylists, "Reorder playlists", true),
                ],
            },
        },
        // 15. Group options: FAVORITES with missing favorites + banner
        Case {
            name: "group_options_favorites_missing_with_banner",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 3,
                missing_favorites_empty: false,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, false, None, false, true, None),
            open: |s| {
                assert!(s.open_group_options(FAVORITES));
            },
            expected: RecordedMenu {
                fixed_heading: Some("Favorites".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(
                        MenuItem::RemoveMissingFavorites,
                        "Remove missing favorites…",
                        true,
                    ),
                    a(
                        MenuItem::DismissMissingFavorites,
                        "Hide the missing favorites notice",
                        true,
                    ),
                ],
            },
        },
        // 16. Group options: FAVORITES with missing favorites, banner dismissed
        Case {
            name: "group_options_favorites_missing_no_banner",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 3,
                missing_favorites_empty: false,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, false, None, false, false, None),
            open: |s| {
                assert!(s.open_group_options(FAVORITES));
            },
            expected: RecordedMenu {
                fixed_heading: Some("Favorites".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(
                        MenuItem::RemoveMissingFavorites,
                        "Remove missing favorites…",
                        true,
                    ),
                ],
            },
        },
        // 17. Group options: FAVORITES without missing favorites, <2 visible favorites
        Case {
            name: "group_options_favorites_no_missing_one_channel",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 1,
                missing_favorites_empty: true,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, false, None, false, false, None),
            open: |s| {
                assert!(s.open_group_options(FAVORITES));
            },
            expected: RecordedMenu {
                fixed_heading: Some("Favorites".to_owned()),
                focus: Some(0),
                rows: vec![a(MenuItem::ReorderChannels, "Reorder channel", false)],
            },
        },
        // 18. Group options: named group (default name -> Restore group name disabled)
        Case {
            name: "group_options_named_group_default_name",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                group_overridden: false,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                false,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                assert!(s.open_group_options(GROUP_ENTRY));
            },
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::RenameGroup, "Rename group name", true),
                    a(MenuItem::ResetGroupName, "Restore group name", false),
                    a(MenuItem::BlockGroup, "Block group", true),
                    a(MenuItem::HideGroup, "Hide group", true),
                    a(MenuItem::ManageGroups, "Manage groups", true),
                    a(MenuItem::ReorderGroups, "Reorder group", true),
                    a(MenuItem::SortGroups, "Group order: Custom order", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", true),
                ],
            },
        },
        // 19. Group options: named group (renamed=true, main window)
        Case {
            name: "group_options_named_group_renamed",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                group_overridden: true,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                false,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                assert!(s.open_group_options(GROUP_ENTRY));
            },
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::RenameGroup, "Rename group name", true),
                    a(MenuItem::ResetGroupName, "Restore group name", true),
                    a(MenuItem::BlockGroup, "Block group", true),
                    a(MenuItem::HideGroup, "Hide group", true),
                    a(MenuItem::ManageGroups, "Manage groups", true),
                    a(MenuItem::ReorderGroups, "Reorder group", true),
                    a(MenuItem::SortGroups, "Group order: Custom order", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", true),
                ],
            },
        },
        // 20. Group settings: desktop (external_player_supported = false)
        Case {
            name: "group_settings_desktop",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                external_player_supported: false,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                true,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                assert!(s.open_empty_group_settings());
            },
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(
                        MenuItem::ShowFavoritesOnly,
                        "Show favorites only: Off",
                        true,
                    ),
                    a(
                        MenuItem::GroupExternalPlayer,
                        "Use external player: Off",
                        false,
                    ),
                    a(MenuItem::GroupEpgOffset, "Guide time offset: 0:00", true),
                    a(MenuItem::ManageGroups, "Manage groups", true),
                ],
            },
        },
        // 21. Group settings: Android tablet/TV (external_player_supported & available = true)
        Case {
            name: "group_settings_android_external_player",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                external_player_supported: true,
                external_player_available: true,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                true,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                assert!(s.open_empty_group_settings());
            },
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(
                        MenuItem::ShowFavoritesOnly,
                        "Show favorites only: Off",
                        true,
                    ),
                    a(
                        MenuItem::GroupExternalPlayer,
                        "Use external player: Off",
                        true,
                    ),
                    a(MenuItem::GroupEpgOffset, "Guide time offset: 0:00", true),
                    a(MenuItem::ManageGroups, "Manage groups", true),
                ],
            },
        },
        // 22. Group EPG offset submenu (opened from GroupSettings)
        Case {
            name: "group_epg_offset_submenu",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                true,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                assert!(s.open_empty_group_settings());
                s.perform(
                    MenuItem::GroupEpgOffset,
                    crate::stores::menu::MenuActivation::SELECT,
                );
            },
            expected: RecordedMenu {
                fixed_heading: Some("Guide time offset · 0:00".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::DecreaseEpgOffset, "15 minutes earlier", true),
                    a(MenuItem::IncreaseEpgOffset, "15 minutes later", true),
                    a(MenuItem::ResetEpgOffset, "Reset to zero", true),
                    a(MenuItem::SaveEpgOffset, "Save", true),
                ],
            },
        },
        // 23. Playlist order menu (focused row tracks current sort choice)
        Case {
            name: "playlist_order_by_name",
            surface: 0,
            port: RecordedMenuPort {
                playlist_sort_choice: "name",
                ..Default::default()
            },
            hooks: base_hooks(90, ALL, false, false, None, false, false, None),
            open: |s| s.open_playlist_order(SourceId(1)),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(2),
                rows: vec![
                    h("Playlist order"),
                    a(MenuItem::PlaylistOrderAdded, "By date added", true),
                    a(MenuItem::PlaylistOrderByName, "By name", true),
                    a(MenuItem::PlaylistOrderManual, "Custom order", true),
                ],
            },
        },
        // 24. External player reset offer
        Case {
            name: "external_player_reset_offer",
            surface: 0,
            port: RecordedMenuPort::default(),
            hooks: base_hooks(90, ALL, false, false, None, false, false, None),
            open: |s| s.offer_external_player_reset(ListId::Group("Sports".to_owned())),
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![a(
                    MenuItem::StopExternalPlayer,
                    "Turn off external player",
                    true,
                )],
            },
        },
        // 25. Program menu opened from Favorites list with 2+ favorites (can reorder + GroupOptions)
        Case {
            name: "program_live_favorites_list_reorderable",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 3,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, true, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Remove from favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("Favorites"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", true),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 26. Program menu opened from Favorites list after favorite removed (<2 visible favorites)
        Case {
            name: "program_live_favorites_list_after_favorite_removed",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 1,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, false, None, false, false, None),
            open: |s| s.open(),
            expected: RecordedMenu {
                fixed_heading: None,
                focus: Some(0),
                rows: vec![
                    a(MenuItem::Search, "Search", true),
                    a(MenuItem::Settings, "Settings", true),
                    h("Live Match · 01:00–02:00"),
                    a(MenuItem::Description, "Details", true),
                    h("Channel 1"),
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ChannelActions, "Channel actions…", true),
                    h("Favorites"),
                    a(MenuItem::ManageFavorites, "Manage favorites…", true),
                    a(MenuItem::ManageBlocked, "Manage blocked channels…", false),
                    a(MenuItem::ManageHidden, "Manage hidden channels…", false),
                    a(MenuItem::CopyChannels, "Copy channels to a group…", false),
                    a(MenuItem::CreateGroup, "New group…", false),
                    a(MenuItem::GroupOptions, "Group options…", true),
                    a(
                        MenuItem::ManageParentalBlocks,
                        "Manage PIN-protected content…",
                        true,
                    ),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 27. Channel menu opened from Favorites list with 2+ favorites (ReorderChannels enabled)
        Case {
            name: "channel_menu_favorites_list_reorderable",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 3,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, true, None, false, false, None),
            open: |s| s.open_channel(0),
            expected: RecordedMenu {
                fixed_heading: Some("Channel 1".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ToggleFavorite, "Remove from favorites", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ProgramActions, "More options", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 28. Channel menu opened from Favorites list after favorite removed (<2 visible favorites)
        Case {
            name: "channel_menu_favorites_list_after_favorite_removed",
            surface: 0,
            port: RecordedMenuPort {
                visible_favorite_count: 1,
                ..Default::default()
            },
            hooks: base_hooks(90, FAVORITES, false, false, None, false, false, None),
            open: |s| s.open_channel(0),
            expected: RecordedMenu {
                fixed_heading: Some("Channel 1".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::ToggleFavorite, "Add to favorites", true),
                    a(MenuItem::AssignEpg, "Choose guide data…", true),
                    a(MenuItem::ChannelOptions, "Channel options…", true),
                    a(MenuItem::BlockChannel, "Block channel", true),
                    a(MenuItem::HideChannel, "Hide channel", true),
                    a(MenuItem::ProtectChannel, "Protect channel with PIN", true),
                    a(MenuItem::ProgramActions, "More options", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", false),
                    a(MenuItem::SortChannels, "Channel order: Custom order", false),
                ],
            },
        },
        // 29. Group options opened from program menu on named group includes GroupSettings
        Case {
            name: "group_options_from_program_menu_includes_group_settings",
            surface: 0,
            port: RecordedMenuPort {
                combined_active: false,
                ..Default::default()
            },
            hooks: base_hooks(
                90,
                GROUP_ENTRY,
                false,
                false,
                None,
                false,
                false,
                Some(SourceId(1)),
            ),
            open: |s| {
                s.open();
                s.perform(
                    MenuItem::GroupOptions,
                    crate::stores::menu::MenuActivation::SELECT,
                );
            },
            expected: RecordedMenu {
                fixed_heading: Some("Sports".to_owned()),
                focus: Some(0),
                rows: vec![
                    a(MenuItem::RenameGroup, "Rename group name", true),
                    a(MenuItem::ResetGroupName, "Restore group name", false),
                    a(MenuItem::BlockGroup, "Block group", true),
                    a(MenuItem::HideGroup, "Hide group", true),
                    a(MenuItem::ManageGroups, "Manage groups", true),
                    a(MenuItem::ReorderGroups, "Reorder group", true),
                    a(MenuItem::SortGroups, "Group order: Custom order", true),
                    a(MenuItem::ReorderChannels, "Reorder channel", true),
                    a(MenuItem::SortChannels, "Channel order: Custom order", true),
                    a(MenuItem::GroupSettings, "Group settings", true),
                ],
            },
        },
    ]
}

struct ReadyTasks;
impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        let _ = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ActivationOutcome {
    item: &'static str,
    calls: Vec<String>,
    menu_open_after: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct DescriptionSnapshot {
    title: String,
    subtitle: String,
    body: String,
    can_record: bool,
}

static TABLE_RESULTS: Mutex<Vec<(&'static str, RecordedMenu, RecordedMenu)>> =
    Mutex::new(Vec::new());
static DESC_RESULTS: Mutex<Option<(DescriptionSnapshot, DescriptionSnapshot)>> = Mutex::new(None);
static ACTIVATION_RESULTS: Mutex<Vec<ActivationOutcome>> = Mutex::new(Vec::new());

#[component]
fn TableFixture() -> impl IntoElement {
    let mut out = Vec::new();
    for case in cases() {
        let store = MenuStore::new(
            case.surface,
            case.port,
            NoTasks,
            QuietNotices,
            crate::stores::surfaces::SurfacesStore::new(),
            case.hooks,
        );
        (case.open)(store);
        out.push((case.name, record(store), case.expected));
    }
    *TABLE_RESULTS.lock().unwrap() = out;
    view().child(text("Table recorded"))
}

#[component]
fn DescriptionFixture() -> impl IntoElement {
    let main = MenuStore::new(
        0,
        RecordedMenuPort::default(),
        NoTasks,
        QuietNotices,
        crate::stores::surfaces::SurfacesStore::new(),
        base_hooks(90, ALL, false, false, None, false, false, None),
    );
    main.open_description(Origin {
        channel: 0,
        program_start: 60,
    });
    let mv = main.description_view().expect("main description open");

    let secondary = MenuStore::new(
        1,
        RecordedMenuPort::default(),
        NoTasks,
        QuietNotices,
        crate::stores::surfaces::SurfacesStore::new(),
        base_hooks(90, ALL, false, false, None, false, false, None),
    );
    secondary.open_description(Origin {
        channel: 0,
        program_start: 60,
    });
    let sv = secondary
        .description_view()
        .expect("secondary description open");

    *DESC_RESULTS.lock().unwrap() = Some((
        DescriptionSnapshot {
            title: mv.title,
            subtitle: mv.subtitle,
            body: mv.body,
            can_record: mv.can_record,
        },
        DescriptionSnapshot {
            title: sv.title,
            subtitle: sv.subtitle,
            body: sv.body,
            can_record: sv.can_record,
        },
    ));
    view().child(text("Description recorded"))
}

#[allow(clippy::too_many_arguments)]
fn recording_hooks(
    log: Rc<RefCell<Vec<String>>>,
    cursor: i32,
    list_entry: usize,
    empty: bool,
    favorite: bool,
    recording: Option<MenuItem>,
    missing_banner: bool,
    shown_source: Option<SourceId>,
) -> MenuHooks {
    let mut h = base_hooks(
        cursor,
        list_entry,
        empty,
        favorite,
        recording,
        false,
        missing_banner,
        shown_source,
    );
    let l1 = Rc::clone(&log);
    h.recording_action = Rc::new(move |action| {
        l1.borrow_mut()
            .push(format!("hook::recording_action({action:?})"));
        true
    });
    let l2 = Rc::clone(&log);
    h.open_favorites_editor = Rc::new(move |source, list| {
        l2.borrow_mut()
            .push(format!("hook::open_favorites_editor({source:?}, {list:?})"));
    });
    let l3 = Rc::clone(&log);
    h.missing_favorites_confirm = Rc::new(move || {
        l3.borrow_mut()
            .push("hook::missing_favorites_confirm()".to_owned());
    });
    let l4 = Rc::clone(&log);
    h.missing_favorites_dismiss = Rc::new(move || {
        l4.borrow_mut()
            .push("hook::missing_favorites_dismiss()".to_owned());
    });
    let l5 = Rc::clone(&log);
    h.settings_guarded = Rc::new(move |run| {
        l5.borrow_mut()
            .push("hook::settings_guarded(enter)".to_owned());
        run();
    });
    h
}

#[component]
fn ActivationFixture() -> impl IntoElement {
    let mut outcomes = Vec::new();
    let run_one = |name: &'static str,
                   port: RecordedMenuPort,
                   hooks: MenuHooks,
                   open: fn(MenuStore),
                   item: MenuItem|
     -> ActivationOutcome {
        let log = Rc::clone(&port.log);
        let store = MenuStore::new(
            0,
            port,
            ReadyTasks,
            QuietNotices,
            crate::stores::surfaces::SurfacesStore::new(),
            hooks,
        );
        open(store);
        // Clear any open-time setup calls (e.g. Remember(origin)) so we capture
        // only what activating `item` itself fires.
        log.borrow_mut().clear();
        store.perform(item, crate::stores::menu::MenuActivation::SELECT);
        ActivationOutcome {
            item: name,
            calls: log.borrow().clone(),
            menu_open_after: store.is_menu_open(),
        }
    };

    // 1. Record (program menu, live)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        ALL,
        false,
        false,
        Some(MenuItem::RecordNow),
        false,
        None,
    );
    outcomes.push(run_one(
        "Record",
        port,
        hooks,
        |s| s.open(),
        MenuItem::Record,
    ));

    // 2. RecordNow (channel menu, live)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        ALL,
        false,
        false,
        Some(MenuItem::RecordNow),
        false,
        None,
    );
    outcomes.push(run_one(
        "RecordNow",
        port,
        hooks,
        |s| s.open_channel(0),
        MenuItem::RecordNow,
    ));

    // 3. StopRecording (program menu, live)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        ALL,
        false,
        false,
        Some(MenuItem::StopRecording),
        false,
        None,
    );
    outcomes.push(run_one(
        "StopRecording",
        port,
        hooks,
        |s| s.open(),
        MenuItem::StopRecording,
    ));

    // 4. CancelRecording (program menu, upcoming)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        150,
        ALL,
        false,
        false,
        Some(MenuItem::CancelRecording),
        false,
        None,
    );
    outcomes.push(run_one(
        "CancelRecording",
        port,
        hooks,
        |s| s.open(),
        MenuItem::CancelRecording,
    ));

    // 5. ToggleFavorite (channel menu)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        ALL,
        false,
        false,
        None,
        false,
        None,
    );
    outcomes.push(run_one(
        "ToggleFavorite",
        port,
        hooks,
        |s| s.open_channel(0),
        MenuItem::ToggleFavorite,
    ));

    // 6. ManageFavorites (program menu)
    let port = RecordedMenuPort::default();
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        ALL,
        false,
        false,
        None,
        false,
        None,
    );
    outcomes.push(run_one(
        "ManageFavorites",
        port,
        hooks,
        |s| s.open(),
        MenuItem::ManageFavorites,
    ));

    // 7. ShowFavoritesOnly (group settings on named group)
    let port = RecordedMenuPort {
        combined_active: false,
        ..Default::default()
    };
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        GROUP_ENTRY,
        true,
        false,
        None,
        false,
        Some(SourceId(1)),
    );
    outcomes.push(run_one(
        "ShowFavoritesOnly",
        port,
        hooks,
        |s| {
            assert!(s.open_empty_group_settings());
        },
        MenuItem::ShowFavoritesOnly,
    ));

    // 8. RemoveMissingFavorites (Favorites group options)
    let port = RecordedMenuPort {
        missing_favorites_empty: false,
        ..Default::default()
    };
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        FAVORITES,
        false,
        false,
        None,
        true,
        None,
    );
    outcomes.push(run_one(
        "RemoveMissingFavorites",
        port,
        hooks,
        |s| {
            assert!(s.open_group_options(FAVORITES));
        },
        MenuItem::RemoveMissingFavorites,
    ));

    // 9. DismissMissingFavorites (Favorites group options)
    let port = RecordedMenuPort {
        missing_favorites_empty: false,
        ..Default::default()
    };
    let hooks = recording_hooks(
        Rc::clone(&port.log),
        90,
        FAVORITES,
        false,
        false,
        None,
        true,
        None,
    );
    outcomes.push(run_one(
        "DismissMissingFavorites",
        port,
        hooks,
        |s| {
            assert!(s.open_group_options(FAVORITES));
        },
        MenuItem::DismissMissingFavorites,
    ));

    *ACTIVATION_RESULTS.lock().unwrap() = outcomes;
    view().child(text("Activations recorded"))
}

#[derive(Clone, PartialEq, Props)]
struct DesktopPopupProps {
    new_window_enabled: bool,
}

#[component]
fn DesktopPopupFixture(props: DesktopPopupProps) -> impl IntoElement {
    let enabled = props.new_window_enabled;
    view()
        .size_full()
        .on_context_menu(move |_: &ContextMenuEvent| {
            let items = crate::shell::desktop::application_menu_items(enabled, || {}, || {});
            drop(nsh_core::element::desktop::popup_menu(items));
        })
        .child(text("Desktop menu mounted"))
}

#[test]
fn menu_store_recorded_rows_match_baseline_table() {
    let root = Root::new::<TableFixture>(|| ());
    let mut app =
        crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
            .unwrap();
    app.wait_for("text:Table recorded").unwrap();

    let recorded = std::mem::take(&mut *TABLE_RESULTS.lock().unwrap());
    assert_eq!(recorded.len(), 29);
    for (name, actual, expected) in recorded {
        assert_eq!(actual, expected, "menu row mismatch in case `{name}`");
    }
}

#[test]
fn menu_store_description_view_matches_baseline() {
    let root = Root::new::<DescriptionFixture>(|| ());
    let mut app =
        crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
            .unwrap();
    app.wait_for("text:Description recorded").unwrap();

    let (main_view, sec_view) = DESC_RESULTS.lock().unwrap().take().unwrap();
    assert_eq!(
        main_view,
        DescriptionSnapshot {
            title: "Live Match".to_owned(),
            subtitle: "Channel 1 · 01:00–02:00".to_owned(),
            body: "Synthetic program summary.".to_owned(),
            can_record: true,
        }
    );
    assert_eq!(
        sec_view,
        DescriptionSnapshot {
            title: "Live Match".to_owned(),
            subtitle: "Channel 1 · 01:00–02:00".to_owned(),
            body: "Synthetic program summary.".to_owned(),
            can_record: false,
        }
    );
}

#[component]
fn ProgramMenuAiringFixture() -> impl IntoElement {
    let port = RecordedMenuPort::default();
    let log = Rc::clone(&port.log);
    let mut hooks = recording_hooks(Rc::clone(&log), 150, ALL, false, false, None, false, None);
    hooks.recording_details_can_record =
        Rc::new(|origin, now| (origin.program_start..origin.program_start + 60).contains(&now));
    let store = MenuStore::new(
        0,
        port,
        ReadyTasks,
        QuietNotices,
        crate::stores::surfaces::SurfacesStore::new(),
        hooks,
    );
    store.open();
    let remember_calls = || {
        log.borrow()
            .iter()
            .filter(|call| call.starts_with("hook::recording_action(Remember"))
            .cloned()
            .collect::<Vec<_>>()
    };
    let expected = ["hook::recording_action(Remember(Origin { channel: 0, program_start: 120 }))"];
    assert_eq!(remember_calls(), expected);

    store.perform(
        MenuItem::Description,
        crate::stores::menu::MenuActivation::SELECT,
    );
    let description = store
        .description_view()
        .expect("program menu Details opens");
    assert_eq!(description.title, "Late Show");
    assert!(!description.can_record);
    assert_eq!(remember_calls(), expected);

    store.close_description();
    log.borrow_mut().clear();
    store.open_description(Origin {
        channel: 1,
        program_start: 60,
    });
    let direct = store.description_view().expect("direct Details opens");
    assert_eq!(direct.title, "Live Match");
    assert!(direct.can_record);
    assert_eq!(
        remember_calls(),
        ["hook::recording_action(Remember(Origin { channel: 1, program_start: 60 }))"]
    );
    text("Program menu airing verified")
}

#[test]
fn program_menu_remembers_its_airing_once_before_opening_details() {
    let root = Root::new::<ProgramMenuAiringFixture>(|| ());
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Program menu airing verified").unwrap();
}

#[test]
fn recordings_and_favorites_activations_pin_hooks_args_order_and_close() {
    let root = Root::new::<ActivationFixture>(|| ());
    let mut app =
        crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
            .unwrap();
    app.wait_for("text:Activations recorded").unwrap();

    let actual = std::mem::take(&mut *ACTIVATION_RESULTS.lock().unwrap());
    let expected = vec![
        ActivationOutcome {
            item: "Record",
            calls: vec![
                "hook::recording_action(RecordOrigin(Origin { channel: 0, program_start: 60 }))"
                    .to_owned(),
            ],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "RecordNow",
            calls: vec![
                "hook::recording_action(PerformChannel(Origin { channel: 0, program_start: 60 }, RecordNow))"
                    .to_owned(),
            ],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "StopRecording",
            calls: vec![
                "hook::recording_action(PerformChannel(Origin { channel: 0, program_start: 60 }, StopRecording))"
                    .to_owned(),
            ],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "CancelRecording",
            calls: vec![
                "hook::recording_action(PerformChannel(Origin { channel: 0, program_start: 120 }, CancelRecording))"
                    .to_owned(),
            ],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "ToggleFavorite",
            calls: vec!["port::toggle_favorite(0)".to_owned()],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "ManageFavorites",
            calls: vec!["hook::open_favorites_editor(All, Some(0))".to_owned()],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "ShowFavoritesOnly",
            calls: vec![
                "port::set_group_preference(SourceId(1), \"Sports\", FavoritesOnly(true))"
                    .to_owned(),
                "port::organization_changed(SourceId(1))".to_owned(),
            ],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "RemoveMissingFavorites",
            calls: vec!["hook::missing_favorites_confirm()".to_owned()],
            menu_open_after: false,
        },
        ActivationOutcome {
            item: "DismissMissingFavorites",
            calls: vec!["hook::missing_favorites_dismiss()".to_owned()],
            menu_open_after: false,
        },
    ];
    assert_eq!(actual, expected);
}

#[test]
fn desktop_menu_bar_matches_recorded_items() {
    // 1. Structural tree (every submenu, label, role, shortcut, separator) on all OSes.
    let items = crate::shell::desktop::application_menu_items(false, || {}, || {});
    let debug_tree = format!("{items:#?}");
    let expected_tree = r#"[
    Submenu {
        label: "Patina",
        items: [
            MenuItem {
                label: "",
                role: Some(
                    About,
                ),
                shortcut: None,
                ..
            },
            Separator,
            MenuItem {
                label: "Settings…",
                role: None,
                shortcut: Some(
                    "mod+,",
                ),
                ..
            },
            Separator,
            MenuItem {
                label: "",
                role: Some(
                    Hide,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    HideOthers,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    ShowAll,
                ),
                shortcut: None,
                ..
            },
            Separator,
            MenuItem {
                label: "",
                role: Some(
                    Quit,
                ),
                shortcut: None,
                ..
            },
        ],
        ..
    },
    Submenu {
        label: "File",
        items: [
            MenuItem {
                label: "New window",
                role: None,
                shortcut: Some(
                    "mod+n",
                ),
                ..
            },
        ],
        ..
    },
    Submenu {
        label: "Edit",
        items: [
            MenuItem {
                label: "",
                role: Some(
                    Undo,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    Redo,
                ),
                shortcut: None,
                ..
            },
            Separator,
            MenuItem {
                label: "",
                role: Some(
                    Cut,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    Copy,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    Paste,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    SelectAll,
                ),
                shortcut: None,
                ..
            },
        ],
        ..
    },
    Submenu {
        label: "View",
        items: [
            MenuItem {
                label: "",
                role: Some(
                    ToggleFullScreen,
                ),
                shortcut: None,
                ..
            },
        ],
        ..
    },
    Submenu {
        label: "Window",
        items: [
            MenuItem {
                label: "",
                role: Some(
                    Minimize,
                ),
                shortcut: None,
                ..
            },
            MenuItem {
                label: "",
                role: Some(
                    Zoom,
                ),
                shortcut: None,
                ..
            },
            Separator,
            MenuItem {
                label: "",
                role: Some(
                    Close,
                ),
                shortcut: None,
                ..
            },
        ],
        ..
    },
]"#;
    assert_eq!(debug_tree, expected_tree);

    // 2. Enabled state of every decoded action (both New window disabled and enabled),
    // verified on Linux as well as macOS via Headless popup_menu decoding.
    for new_window_enabled in [false, true] {
        let root = nsh_testing::windowed_root_with::<DesktopPopupFixture>(move || {
            DesktopPopupProps { new_window_enabled }
        });
        let mut config = nsh_engine::EngineConfig::new(root);
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        config.environment.os = nsh_core::platform::Os::MacOs;
        let mut app = crate::test_support::headless::Headless::start(config).unwrap();
        app.wait_for("text:Desktop menu mounted").unwrap();
        app.right_click("text:Desktop menu mounted").unwrap();
        let entries = app.menu().expect("decoded desktop menu entries");
        let summary: Vec<(&str, bool)> = entries
            .iter()
            .map(|e| (e.label.as_str(), !e.disabled))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Patina > ", true),
                ("Patina > Settings…", true),
                ("Patina > ", true),
                ("Patina > ", true),
                ("Patina > ", true),
                ("Patina > ", true),
                ("File > New window", new_window_enabled),
                ("Edit > ", true),
                ("Edit > ", true),
                ("Edit > ", true),
                ("Edit > ", true),
                ("Edit > ", true),
                ("Edit > ", true),
                ("View > ", true),
                ("Window > ", true),
                ("Window > ", true),
                ("Window > ", true),
            ],
            "decoded menu entries for new_window_enabled={new_window_enabled}"
        );
    }
}

#[component]
fn LateMenuReplyFixture() -> impl IntoElement {
    use iptv_nav::Action;

    let port = RecordedMenuPort {
        combined_active: false,
        player_popups_supported: true,
        external_player_supported: true,
        ..Default::default()
    };
    let reply = port.reply.clone();
    let source = Rc::new(Cell::new(Some(SourceId(1))));
    let mut hooks = base_hooks(
        90,
        GROUP_ENTRY,
        false,
        false,
        None,
        false,
        false,
        source.get(),
    );
    hooks.shown_source = {
        let source = source.clone();
        Rc::new(move || source.get())
    };
    hooks.can_open_player_window = Rc::new(|_| true);
    let store = MenuStore::new(
        0,
        port,
        ReadyTasks,
        QuietNotices,
        crate::stores::surfaces::SurfacesStore::new(),
        hooks,
    );

    // A result produced before the menu opened is delivered to its ordinary
    // catalog observer only after the viewer has opened and focused a row.
    let publish = |result| {
        reply.set(result);
        store.catalog_changed();
    };
    let focus = || {
        let panel = store.panel_view();
        panel.focus.and_then(|index| panel.rows[index].item)
    };
    let enabled = |item| {
        store
            .panel_view()
            .rows
            .iter()
            .any(|row| row.item == Some(item) && row.enabled)
    };

    store.open_channel(0);
    store.key_menu(Action::MoveDown);
    let before = focus();
    publish(CatalogReply::Reordered);
    assert_eq!(
        store.panel_view().fixed_heading.as_deref(),
        Some("Channel 1")
    );
    assert_eq!(focus(), before);
    publish(CatalogReply::ChannelRemoved);
    assert!(!store.is_menu_open());

    reply.set(CatalogReply::Pending);
    store.open();
    assert!(enabled(MenuItem::Description));
    assert!(enabled(MenuItem::AssignEpg));
    publish(CatalogReply::ProgramReplaced);
    assert!(store.is_menu_open());
    assert!(!enabled(MenuItem::Description));
    assert!(enabled(MenuItem::AssignEpg));
    assert!(enabled(MenuItem::WatchInNewWindow));
    store.perform(
        MenuItem::Description,
        crate::stores::menu::MenuActivation::SELECT,
    );
    assert!(
        store.is_menu_open(),
        "a stale program action cannot be activated"
    );

    reply.set(CatalogReply::Pending);
    store.open_channel(0);
    source.set(Some(SourceId(2)));
    publish(CatalogReply::Pending);
    assert!(
        !store.is_menu_open(),
        "the same channel key belongs to another source"
    );

    assert!(store.open_group_options(GROUP_ENTRY));
    assert!(!enabled(MenuItem::ResetGroupName));
    publish(CatalogReply::Reordered);
    assert!(enabled(MenuItem::ResetGroupName));
    publish(CatalogReply::GroupRemoved);
    assert!(!store.is_menu_open());

    reply.set(CatalogReply::Pending);
    store.open();
    store.perform(
        MenuItem::GroupOptions,
        crate::stores::menu::MenuActivation::SELECT,
    );
    store.perform(
        MenuItem::GroupSettings,
        crate::stores::menu::MenuActivation::SELECT,
    );
    assert!(!enabled(MenuItem::GroupExternalPlayer));
    publish(CatalogReply::Reordered);
    assert!(enabled(MenuItem::GroupExternalPlayer));
    store.perform(
        MenuItem::GroupEpgOffset,
        crate::stores::menu::MenuActivation::SELECT,
    );
    store.perform(
        MenuItem::IncreaseEpgOffset,
        crate::stores::menu::MenuActivation::SELECT,
    );
    let edited = store.panel_view().fixed_heading.unwrap();
    assert!(edited.contains("+0:15"), "{edited}");
    publish(CatalogReply::Pending);
    assert_eq!(
        store.panel_view().fixed_heading.as_deref(),
        Some(edited.as_str())
    );
    store.back();
    assert!(
        !enabled(MenuItem::GroupExternalPlayer),
        "Back shows refreshed settings"
    );
    store.back();
    assert!(
        !enabled(MenuItem::ResetGroupName),
        "Back shows refreshed group options"
    );

    reply.set(CatalogReply::Pending);
    store.open_playlist_order(SourceId(1));
    let order = record(store);
    publish(CatalogReply::Reordered);
    assert_eq!(record(store), order);
    publish(CatalogReply::PlaylistRemoved);
    assert!(!store.is_menu_open());

    reply.set(CatalogReply::Pending);
    store.offer_external_player_reset(ListId::Group("Sports".to_owned()));
    publish(CatalogReply::Reordered);
    assert_eq!(focus(), Some(MenuItem::StopExternalPlayer));
    reply.set(CatalogReply::GroupRemoved);
    store.perform(
        MenuItem::StopExternalPlayer,
        crate::stores::menu::MenuActivation::SELECT,
    );
    assert!(
        !store.is_menu_open(),
        "activation rechecks that the group still exists"
    );

    view().child(text("Late menu replies checked"))
}

#[test]
fn guide_menu_targets_and_focus_survive_only_a_compatible_catalog_reply() {
    let root = Root::of::<LateMenuReplyFixture>();
    let mut app =
        crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
            .unwrap();
    app.wait_for("text:Late menu replies checked").unwrap();
}

struct RecordedNotices(Rc<RefCell<Vec<StoreNotice>>>);
impl NoticePort for RecordedNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.borrow_mut().push(notice);
    }
}

#[component]
fn GroupRenameIncarnationFixture() -> impl IntoElement {
    use crate::stores::menu::{MenuActivation, MenuOrgAction};

    let mut initial = playlist(1, "Alpha");
    initial.incarnation = "inc-1".into();
    let live_playlists = Rc::new(RefCell::new(vec![initial]));
    let port = RecordedMenuPort {
        combined_active: false,
        group_overridden: true,
        live_playlists: Some(Rc::clone(&live_playlists)),
        ..Default::default()
    };
    let log = Rc::clone(&port.log);
    let notices = Rc::new(RefCell::new(Vec::new()));
    let org_actions = Rc::new(RefCell::new(Vec::new()));
    let org_actions_hook = Rc::clone(&org_actions);
    let mut hooks = base_hooks(
        90,
        GROUP_ENTRY,
        false,
        false,
        None,
        false,
        false,
        Some(SourceId(1)),
    );
    hooks.organization_action = Rc::new(move |action| {
        org_actions_hook.borrow_mut().push(action);
    });
    let store = MenuStore::new(
        0,
        port,
        ReadyTasks,
        RecordedNotices(Rc::clone(&notices)),
        crate::stores::surfaces::SurfacesStore::new(),
        hooks,
    );

    // 1. RenameGroup forwards the incarnation captured when the menu opened.
    assert!(store.open_group_options(GROUP_ENTRY));
    live_playlists.borrow_mut()[0].incarnation = "inc-2".into();
    store.perform(MenuItem::RenameGroup, MenuActivation::SELECT);
    assert!(notices.borrow().is_empty());
    assert_eq!(org_actions.borrow().len(), 1);
    match &org_actions.borrow()[0] {
        MenuOrgAction::RenameGroup {
            source,
            incarnation,
            id,
        } => {
            assert_eq!(*source, SourceId(1));
            assert_eq!(incarnation, "inc-1");
            assert_eq!(id, "Sports");
        }
        other => panic!("unexpected organization action: {other:?}"),
    }

    // 2. ResetGroupName forwards the incarnation captured when the menu opened.
    live_playlists.borrow_mut()[0].incarnation = "inc-1".into();
    assert!(store.open_group_options(GROUP_ENTRY));
    live_playlists.borrow_mut()[0].incarnation = "inc-2".into();
    store.perform(MenuItem::ResetGroupName, MenuActivation::SELECT);
    assert!(notices.borrow().is_empty());
    assert!(
        log.borrow()
            .iter()
            .any(|entry| entry == "port::reset_group_name(SourceId(1), \"inc-1\", \"Sports\")"),
        "expected reset_group_name with inc-1, got {:?}",
        log.borrow()
    );

    // 3. Missing playlist at menu-open time fails closed for both actions.
    org_actions.borrow_mut().clear();
    log.borrow_mut().clear();
    live_playlists.borrow_mut().clear();
    assert!(store.open_group_options(GROUP_ENTRY));
    store.perform(MenuItem::RenameGroup, MenuActivation::SELECT);
    assert!(store.open_group_options(GROUP_ENTRY));
    store.perform(MenuItem::ResetGroupName, MenuActivation::SELECT);
    assert!(org_actions.borrow().is_empty());
    assert!(
        !log.borrow()
            .iter()
            .any(|entry| entry.starts_with("port::reset_group_name")),
        "reset_group_name must not run without a captured incarnation: {:?}",
        log.borrow()
    );
    assert_eq!(
        *notices.borrow(),
        [StoreNotice::ChangeSaveFailed, StoreNotice::ChangeSaveFailed]
    );

    view().child(text("Group rename incarnation checked"))
}

#[test]
fn group_rename_and_reset_forward_menu_open_incarnation_and_fail_closed_when_missing() {
    let root = Root::of::<GroupRenameIncarnationFixture>();
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Group rename incarnation checked")
        .unwrap();
}

/// Whether a channel menu is still on the program it opened on, read three
/// ways: by its rows, by More options and by each recording action.
#[component]
fn ChannelMenuAiringFixture() -> impl IntoElement {
    // (what changed after the menu opened, the reply, the guide offset)
    let changes = [
        ("nothing", CatalogReply::Pending, 0),
        ("program", CatalogReply::ProgramReplaced, 0),
        ("offset", CatalogReply::Pending, 30),
    ];
    let actions = [
        MenuItem::RecordNow,
        MenuItem::StopRecording,
        MenuItem::CancelRecording,
    ];
    for (recording, (changed, reply, moved)) in actions
        .into_iter()
        .flat_map(|action| changes.map(|change| (action, change)))
    {
        let open = || {
            let port = RecordedMenuPort::default();
            let (log, seen) = (Rc::clone(&port.log), Rc::clone(&port.reply));
            let offset = Rc::new(Cell::new(0));
            let read = Rc::clone(&offset);
            let mut hooks = recording_hooks(
                Rc::clone(&log),
                90,
                ALL,
                false,
                false,
                Some(recording),
                false,
                None,
            );
            hooks.guide_offset = Rc::new(move |_, _| read.get());
            let store = MenuStore::new(
                0,
                port,
                ReadyTasks,
                QuietNotices,
                crate::stores::surfaces::SurfacesStore::new(),
                hooks,
            );
            store.open_channel(0);
            seen.set(reply);
            offset.set(moved);
            log.borrow_mut().clear();
            (store, log)
        };
        let has = |store: MenuStore, item: MenuItem| {
            record(store).rows.iter().any(|row| row.item == Some(item))
        };
        let same = changed == "nothing";

        // The rows, when they are next read: the recording action is offered and
        // More options enabled only for the program the menu opened on.
        let (store, _) = open();
        store.sync_rows();
        assert_eq!(has(store, recording), same, "rows, {recording:?} {changed}");
        let more = record(store)
            .rows
            .iter()
            .any(|row| row.item == Some(MenuItem::ProgramActions) && row.enabled);
        assert_eq!(more, same, "rows, {changed}");

        // More options: the program's menu, else the channel menu again, with
        // More options enabled for what is on now.
        let (store, _) = open();
        store.perform(
            MenuItem::ProgramActions,
            crate::stores::menu::MenuActivation::SELECT,
        );
        assert!(store.is_menu_open(), "More options, {changed}");
        assert_eq!(
            has(store, MenuItem::ProgramActions),
            !same,
            "More options, {changed}"
        );
        if !same {
            let again = record(store)
                .rows
                .iter()
                .any(|row| row.item == Some(MenuItem::ProgramActions) && row.enabled);
            assert!(again, "More options, {changed}");
        }

        // The recording action: it runs, else nothing does and the menu reopens
        // on what is on now, offering the action for it.
        let (store, log) = open();
        store.perform(recording, crate::stores::menu::MenuActivation::SELECT);
        let ran = log
            .borrow()
            .iter()
            .any(|call| call.contains("PerformChannel"));
        assert_eq!(ran, same, "{recording:?}, {changed}: {:?}", log.borrow());
        assert_eq!(store.is_menu_open(), !same, "{recording:?}, {changed}");
        if !same {
            assert!(
                has(store, recording),
                "{recording:?}, {changed}: the menu did not reopen"
            );
        }
    }
    text("Channel menu airing verified")
}

#[test]
fn a_channel_menu_acts_only_on_the_program_it_opened_on() {
    let root = Root::new::<ChannelMenuAiringFixture>(|| ());
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Channel menu airing verified").unwrap();
}

/// The program menu's actions on its program. A prop crosses as a number.
const PROGRAM_ACTIONS: [MenuItem; 5] = [
    MenuItem::Record,
    MenuItem::StopRecording,
    MenuItem::CancelRecording,
    MenuItem::Description,
    MenuItem::StartFromBeginning,
];

#[derive(Clone, PartialEq, Props)]
struct OpenProgramMenuFixtureProps {
    action: usize,
}

#[component]
fn OpenProgramMenuFixture(props: OpenProgramMenuFixtureProps) -> impl IntoElement {
    let item = PROGRAM_ACTIONS[props.action];
    // (what changed after the menu opened, the reply, the guide offset,
    // where the program under the menu starts now)
    let changes = [
        ("nothing", CatalogReply::Pending, 0, 60),
        ("program", CatalogReply::ProgramReplaced, 0, -60),
        ("end", CatalogReply::ProgramExtended, 0, 60),
        ("offset", CatalogReply::Pending, 30, 60),
    ];
    let mut failures = Vec::new();
    for (changed, reply, moved, start) in changes {
        let port = RecordedMenuPort {
            catchup_days: 3,
            ..RecordedMenuPort::default()
        };
        let (log, seen) = (Rc::clone(&port.log), Rc::clone(&port.reply));
        let offset = Rc::new(Cell::new(0));
        let read = Rc::clone(&offset);
        let recording = match item {
            MenuItem::StopRecording | MenuItem::CancelRecording => item,
            _ => MenuItem::RecordNow,
        };
        let mut hooks = recording_hooks(
            Rc::clone(&log),
            90,
            ALL,
            false,
            false,
            Some(recording),
            false,
            None,
        );
        hooks.guide_offset = Rc::new(move |_, _| read.get());
        let archive = Rc::clone(&log);
        hooks.select_archive = Rc::new(move |_, _, program, _| {
            archive
                .borrow_mut()
                .push(format!("hook::select_archive({program:?})"));
        });
        hooks.allow_guide_channel = Rc::new(|_| true);
        let store = MenuStore::new(
            0,
            port,
            ReadyTasks,
            QuietNotices,
            crate::stores::surfaces::SurfacesStore::new(),
            hooks,
        );
        store.open();
        seen.set(reply);
        offset.set(moved);
        log.borrow_mut().clear();
        store.perform(item, crate::stores::menu::MenuActivation::SELECT);

        let calls = log.borrow().clone();
        let acted = store.is_description_open()
            || calls.iter().any(|call| {
                call.contains("RecordOrigin")
                    || call.contains("PerformChannel")
                    || call.contains("select_archive")
            });
        if changed == "nothing" {
            if !acted || store.is_menu_open() {
                failures.push(format!("{changed}: did not act: {calls:?}"));
            }
            continue;
        }
        // Nothing ran, and the menu opened again on what the guide has now,
        // offering the action for it.
        let reopened = format!(
            "hook::recording_action(Remember(Origin {{ channel: 0, program_start: {start} }}))"
        );
        if acted || calls != [reopened] {
            failures.push(format!("{changed}: acted {acted}, calls {calls:?}"));
        } else if !record(store)
            .rows
            .iter()
            .any(|row| row.item == Some(item) && row.enabled)
        {
            failures.push(format!("{changed}: the new menu lacks the action"));
        }
    }
    assert!(failures.is_empty(), "{item:?}: {failures:#?}");
    text("Program menu airing verified")
}

fn program_menu_acts_only_on_its_program(action: usize) {
    let root = Root::new::<OpenProgramMenuFixture>(move || OpenProgramMenuFixtureProps { action });
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Program menu airing verified").unwrap();
}

#[test]
fn a_program_menu_records_only_the_program_it_opened_on() {
    program_menu_acts_only_on_its_program(0);
}

#[test]
fn a_program_menu_stops_recording_only_the_program_it_opened_on() {
    program_menu_acts_only_on_its_program(1);
}

#[test]
fn a_program_menu_cancels_recording_only_the_program_it_opened_on() {
    program_menu_acts_only_on_its_program(2);
}

#[test]
fn a_program_menu_describes_only_the_program_it_opened_on() {
    program_menu_acts_only_on_its_program(3);
}

#[test]
fn a_program_menu_replays_only_the_program_it_opened_on() {
    program_menu_acts_only_on_its_program(4);
}

/// What the channel menu's Block rows read and do for a channel that is not
/// blocked, blocked itself, or blocked only through its group (and for a
/// group that is or is not blocked). The organization editor reads the same
/// state as "Blocked by group"; the menu row reads it too and is disabled.
#[component]
fn ChannelBlockFixture() -> impl IntoElement {
    use crate::stores::menu::{MenuActivation, MenuOrgAction};

    let rows_of = |block: Block, group_blocked: bool| {
        let port = RecordedMenuPort {
            channel_block: block,
            group_blocked,
            ..Default::default()
        };
        let notices = Rc::new(RefCell::new(Vec::new()));
        let actions = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&actions);
        let mut hooks = base_hooks(
            90,
            GROUP_ENTRY,
            false,
            false,
            None,
            false,
            false,
            Some(SourceId(1)),
        );
        hooks.live_target = Rc::new(|channel| {
            Some(iptv_core::parental::Target::live(
                1,
                format!("ch-{}", channel + 1),
            ))
        });
        hooks.organization_action = Rc::new(move |action| recorded.borrow_mut().push(action));
        let store = MenuStore::new(
            0,
            port,
            ReadyTasks,
            RecordedNotices(Rc::clone(&notices)),
            crate::stores::surfaces::SurfacesStore::new(),
            hooks,
        );
        (store, notices, actions)
    };
    let block_rows = |store: MenuStore| {
        record(store)
            .rows
            .into_iter()
            .filter(|row| {
                matches!(
                    row.item,
                    Some(MenuItem::BlockChannel | MenuItem::BlockGroup)
                )
            })
            .map(|row| (row.item.unwrap(), row.label, row.enabled))
            .collect::<Vec<_>>()
    };
    let set_blocks = |actions: &Rc<RefCell<Vec<MenuOrgAction>>>| {
        actions
            .borrow()
            .iter()
            .map(|action| match action {
                MenuOrgAction::SetBlock {
                    source,
                    kind,
                    id,
                    blocked,
                } => (*source, *kind, id.clone(), *blocked),
                other => panic!("unexpected organization action: {other:?}"),
            })
            .collect::<Vec<_>>()
    };

    // Not blocked: the row offers to block; the channel is blocked.
    let (store, notices, actions) = rows_of(Block::None, false);
    store.open_channel(0);
    assert_eq!(
        block_rows(store),
        [(MenuItem::BlockChannel, "Block channel".to_owned(), true)]
    );
    store.perform(MenuItem::BlockChannel, MenuActivation::SELECT);
    assert_eq!(
        set_blocks(&actions),
        [(SourceId(1), BlockKind::Channel, "ch-1".to_owned(), true)]
    );
    assert!(notices.borrow().is_empty());

    // Blocked itself: the row offers to unblock it.
    let (store, notices, actions) = rows_of(Block::Channel, false);
    store.open_channel(0);
    assert_eq!(
        block_rows(store),
        [(MenuItem::BlockChannel, "Unblock channel".to_owned(), true)]
    );
    store.perform(MenuItem::BlockChannel, MenuActivation::SELECT);
    assert_eq!(
        set_blocks(&actions),
        [(SourceId(1), BlockKind::Channel, "ch-1".to_owned(), false)]
    );
    assert!(notices.borrow().is_empty());

    // Blocked only through its group: the row reads "Blocked by group" and is
    // disabled, as the organization editor reads it. Pressing it does
    // nothing (the row is not offered), so there is no notice either.
    let (store, notices, actions) = rows_of(Block::Group, true);
    store.open_channel(0);
    assert_eq!(
        block_rows(store),
        [(MenuItem::BlockChannel, "Blocked by group".to_owned(), false)]
    );
    store.perform(MenuItem::BlockChannel, MenuActivation::SELECT);
    assert!(actions.borrow().is_empty());
    assert!(notices.borrow().is_empty());

    // A group is blocked or not, never "by a group".
    for (group_blocked, label) in [(false, "Block group"), (true, "Unblock group")] {
        let (store, notices, actions) = rows_of(Block::None, group_blocked);
        assert!(store.open_group_options(GROUP_ENTRY));
        assert_eq!(
            block_rows(store),
            [(MenuItem::BlockGroup, label.to_owned(), true)]
        );
        store.perform(MenuItem::BlockGroup, MenuActivation::SELECT);
        assert_eq!(
            set_blocks(&actions),
            [(
                SourceId(1),
                BlockKind::Group,
                "Sports".to_owned(),
                !group_blocked
            )]
        );
        assert!(notices.borrow().is_empty());
    }

    view().child(text("Channel block checked"))
}

#[test]
fn the_channel_menu_toggles_a_direct_block_and_refuses_one_through_the_group() {
    let root = Root::of::<ChannelBlockFixture>();
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Channel block checked").unwrap();
}
