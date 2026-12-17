//! Context menus (Long OK / Menu): rows of section headings and actions,
//! focus that skips headings and disabled actions, and the content the menu
//! was opened on so focus returns there when it closes.
//!
//! [`program_menu`] follows the structure observed in the reference UX's
//! program menu:
//! global actions, then the program's, the channel's and the group's
//! sections. Program actions that cannot apply are **omitted** (not shown
//! disabled); which actions are enabled is the app's call (what it has
//! built). Labels are the shell's own (i18n), not stored here.

use crate::lists::ListId;
use crate::sports::Panel;
use iptv_core::guide::{Airing, Program};
use iptv_library::SourceId;

/// Whether a program or channel menu is still on the program it opened on: the
/// same airing, at the same guide offset. Each pair is (program, offset): as
/// the menu opened, and as the guide has it now. A menu's rows and actions on
/// the program hold only while this does.
#[must_use]
pub fn still_on_program(opened: (Program, i32), now: (Program, i32)) -> bool {
    opened == now
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuItem {
    // Global.
    Search,
    Settings,
    // Program.
    StartFromBeginning,
    WatchInNewWindow,
    Record,
    RecordNow,
    CancelRecording,
    StopRecording,
    Description,
    // Channel.
    ToggleFavorite,
    RenameChannel,
    ResetChannelName,
    BlockChannel,
    BlockGroup,
    HideChannel,
    AssignEpg,
    ChannelOptions,
    ChannelActions,
    ProgramActions,
    ProtectChannel,
    // Playlist (a playlist's heading in the groups column).
    TogglePlaylist(SourceId),
    ReorderPlaylists,
    PlaylistOrderAdded,
    PlaylistOrderByName,
    PlaylistOrderManual,
    // Group.
    ManageFavorites,
    ManageBlocked,
    ManageHidden,
    ReorderChannels,
    /// Unstars the favorites missing from their playlists' latest updates,
    /// after a confirmation.
    RemoveMissingFavorites,
    /// Hides the missing-favorites notice until the set changes (what its
    /// × does, for a remote).
    DismissMissingFavorites,
    SortChannels,
    CopyChannels,
    CreateGroup,
    GroupOptions,
    GroupSettings,
    SortGroups,
    ReorderGroups,
    ManageGroups,
    RenameGroup,
    ResetGroupName,
    ShowFavoritesOnly,
    GroupExternalPlayer,
    /// Turns the group's external player off, offered when a handoff found
    /// no player to take it.
    StopExternalPlayer,
    GroupEpgOffset,
    DecreaseEpgOffset,
    IncreaseEpgOffset,
    ResetEpgOffset,
    SaveEpgOffset,
    HideGroup,
    ProtectGroup,
    ManageParentalBlocks,
    /// A row of a Sports panel (a game, a bye week, a team or a group).
    Sports(SportsItem),
}

/// What a Sports panel row does. A number names the channel, team or
/// league the row acts on by a stable hash of its identity, so a row keeps
/// its meaning while the panel's other rows come and go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SportsItem {
    /// Sets a reminder for the game's kickoff.
    Remind,
    CancelReminder,
    /// Focusable status of an existing club reminder.
    KeepReminder,
    /// Requests or restores permission to deliver a saved reminder.
    EnableReminderNotifications,
    /// Watches one channel full screen.
    Watch(u64),
    /// Watches a finished or live game from kickoff, where catch-up has it.
    FromKickoff(u64),
    /// Switches to the playlist that carries this channel's verified airing.
    Switch(u64),
    Multiview(u64),
    Record(u64),
    ChannelInfo(u64),
    ShowMoreChannels,
    PreviousChannels,
    ForgetAnswer,
    /// Adds a team or a league to Favorites, or asks before removing it.
    Favorite(u64),
    TeamOptions(u64),
    TeamChannels,
    SaveTeamChannels(u64),
    PreferredChannel(u64),
    PreferFeed(u64),
    AutomaticFeed,
    /// Shows or hides this game's score only.
    Score,
    Guide,
    LiveGames,
    AddPlaylist,
    /// Answers the question before removing a favorite.
    KeepFavorite,
    RemoveFavorite,
    Hide,
    Earlier,
    Later,
    ManageHidden,
    /// Shows a hidden league or team again.
    Show(u64),
    GameDetails,
}

/// Section headings (never focused).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heading {
    PlaylistOrder,
    Program,
    Channel,
    Group,
    /// A game's channels.
    WhereToWatch,
    /// A game's channels when none is verified.
    NotSure,
    /// The rest of a Sports panel.
    More,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Heading(Heading),
    Action {
        item: MenuItem,
        enabled: bool,
    },
    /// A line of facts the panel's source supplies (a team, the game's
    /// state, a note). It never takes focus.
    Info(u16),
}

impl Row {
    fn focusable(&self) -> bool {
        matches!(self, Row::Action { enabled: true, .. })
    }
}

/// A resolved program position in the current catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub channel: usize,
    pub program_start: i32,
}

/// The rows offered for a group or playlist in the guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMenuKind {
    Options(GroupMenuEntry),
    Settings,
    Offset,
    PlaylistOrder(SourceId),
    ExternalPlayerReset,
}

/// Where the viewer opened the group's options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMenuEntry {
    Heading,
    Program,
}

/// The content addressed by the menu, independent of catalog order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Program {
        channel: String,
        program: Program,
        offset: i32,
    },
    Channel {
        channel: String,
        program: Program,
        offset: i32,
    },
    Group(GroupMenuKind),
    /// A Sports panel, whose rows the Sports hub supplies.
    Sports(Panel),
}

impl Target {
    pub fn channel_key(&self) -> Option<&str> {
        match self {
            Self::Program { channel, .. } | Self::Channel { channel, .. } => Some(channel),
            Self::Group(_) | Self::Sports(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub rows: Vec<Row>,
    pub focus: usize,
    pub target: Target,
    pub list: ListId,
    pub group_offset: Option<i32>,
    /// The compact context to return to after inspecting its full options.
    pub parent: Option<Box<Menu>>,
    /// The menu was opened for the full-screen player's channel or game.
    /// That target can be outside the guide list the viewer last browsed.
    pub playing_context: bool,
}

impl Menu {
    /// A menu focused on its first enabled action.
    pub fn new(rows: Vec<Row>, target: Target, list: ListId) -> Menu {
        let focus = rows.iter().position(Row::focusable).unwrap_or(0);
        Menu {
            rows,
            focus,
            target,
            list,
            group_offset: None,
            parent: None,
            playing_context: false,
        }
    }

    pub fn focused(&self) -> Option<MenuItem> {
        self.action_at(self.focus)
    }

    /// Focuses an available action, including a checkbox selected by touch.
    pub fn focus_on(&mut self, item: MenuItem) {
        if let Some(index) = (0..self.rows.len()).find(|&index| self.action_at(index) == Some(item))
        {
            self.focus = index;
        }
    }

    /// Updates the actions for the same target and keeps focus by action.
    pub fn replace_rows(&mut self, rows: Vec<Row>) {
        let focused = self.focused();
        self.focus = rows
            .iter()
            .position(|row| match (*row, focused) {
                (
                    Row::Action {
                        item,
                        enabled: true,
                    },
                    Some(before),
                ) => item == before || (recording_action(item) && recording_action(before)),
                _ => false,
            })
            .or_else(|| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, row)| row.focusable())
                    .min_by_key(|(index, _)| index.abs_diff(self.focus))
                    .map(|(index, _)| index)
            })
            .unwrap_or(0);
        self.rows = rows;
    }

    /// Moves to the next focusable row in `step`'s direction; stays at the
    /// ends (no wrap).
    pub fn move_focus(&mut self, step: isize) {
        if step == 0 {
            return;
        }
        let mut at = self.focus as isize;
        loop {
            at += step.signum();
            if at < 0 {
                return;
            }
            match self.rows.get(at as usize) {
                None => return,
                Some(r) if r.focusable() => {
                    self.focus = at as usize;
                    return;
                }
                Some(_) => {}
            }
        }
    }

    /// The action under a pointer or touch, if it is enabled.
    pub fn action_at(&self, index: usize) -> Option<MenuItem> {
        match self.rows.get(index) {
            Some(Row::Action {
                item,
                enabled: true,
            }) => Some(*item),
            _ => None,
        }
    }
}

fn recording_action(item: MenuItem) -> bool {
    use MenuItem::*;
    matches!(item, Record | RecordNow | CancelRecording | StopRecording)
}

/// The program actions that apply, in order (`now`: guide minutes;
/// `catchup_days`: the channel's archive window, 0 = none).
pub fn program_actions(program: Program, catchup_days: u8, now: i32) -> Vec<MenuItem> {
    use MenuItem::*;
    let in_archive = program.can_replay(now, catchup_days);
    let mut items = match program.airing(now) {
        Airing::Live if in_archive => vec![StartFromBeginning, Record],
        Airing::Live => vec![Record],
        Airing::Ended if in_archive => vec![StartFromBeginning],
        Airing::Ended => vec![],
        // Only a program on now can be recorded: `Record` starts recording
        // it now. A future program has no recording action.
        Airing::Upcoming => vec![],
    };
    items.push(Description);
    items
}

const CHANNEL_ACTIONS: [MenuItem; 6] = [
    MenuItem::ToggleFavorite,
    MenuItem::BlockChannel,
    MenuItem::HideChannel,
    MenuItem::AssignEpg,
    MenuItem::ChannelOptions,
    MenuItem::ProtectChannel,
];

/// Actions shared by the guide's program menu and a group's own menu.
const GROUP_ACTIONS: [MenuItem; 10] = [
    MenuItem::ManageFavorites,
    MenuItem::ManageBlocked,
    MenuItem::ManageHidden,
    MenuItem::CopyChannels,
    MenuItem::CreateGroup,
    MenuItem::BlockGroup,
    MenuItem::HideGroup,
    MenuItem::GroupOptions,
    MenuItem::ProtectGroup,
    MenuItem::ManageParentalBlocks,
];

const CHANNEL_ORDER_ACTIONS: [MenuItem; 2] = [MenuItem::ReorderChannels, MenuItem::SortChannels];

/// The channel's fixed actions, with optional recording and desktop playback.
pub fn channel_menu(
    recording: Option<MenuItem>,
    new_window: Option<bool>,
    name_overridden: Option<bool>,
    can_order: impl Fn(MenuItem) -> bool,
) -> Vec<Row> {
    use MenuItem::*;
    let action = |item| Row::Action {
        item,
        enabled: true,
    };
    let mut rows = vec![action(ToggleFavorite)];
    if let Some(enabled) = name_overridden {
        rows.extend([
            action(RenameChannel),
            Row::Action {
                item: ResetChannelName,
                enabled,
            },
        ]);
    }
    rows.extend(recording.map(action));
    if let Some(enabled) = new_window {
        rows.push(Row::Action {
            item: WatchInNewWindow,
            enabled,
        });
    }
    rows.extend(
        [
            AssignEpg,
            ChannelOptions,
            BlockChannel,
            HideChannel,
            ProtectChannel,
            ProgramActions,
        ]
        .map(action),
    );
    rows.extend(CHANNEL_ORDER_ACTIONS.map(|item| Row::Action {
        item,
        enabled: can_order(item),
    }));
    rows
}

/// The focused list's settings and group management shortcuts.
pub fn group_options(available: impl Fn(MenuItem) -> bool) -> Vec<Row> {
    use MenuItem::*;
    standalone(
        [
            ReorderPlaylists,
            RenameGroup,
            ResetGroupName,
            BlockGroup,
            HideGroup,
            ManageGroups,
            ReorderGroups,
            SortGroups,
            ReorderChannels,
            SortChannels,
        ],
        available,
    )
}

/// Edits a guide time correction in fifteen-minute increments.
pub fn group_offset_menu(list: ListId, minutes: i32) -> Menu {
    use MenuItem::*;
    let rows = [
        DecreaseEpgOffset,
        IncreaseEpgOffset,
        ResetEpgOffset,
        SaveEpgOffset,
    ]
    .into_iter()
    .map(|item| Row::Action {
        item,
        enabled: true,
    })
    .collect();
    let mut menu = Menu::new(rows, Target::Group(GroupMenuKind::Offset), list);
    menu.group_offset = Some(minutes);
    menu
}

impl Menu {
    pub fn step_group_offset(&mut self, delta: i32) {
        use iptv_core::organization::{GROUP_EPG_OFFSET_MAX, GROUP_EPG_OFFSET_MIN};
        if let Some(offset) = &mut self.group_offset {
            *offset = (*offset + delta * 15).clamp(GROUP_EPG_OFFSET_MIN, GROUP_EPG_OFFSET_MAX);
        }
    }
}

fn standalone(
    actions: impl IntoIterator<Item = MenuItem>,
    available: impl Fn(MenuItem) -> bool,
) -> Vec<Row> {
    actions
        .into_iter()
        .filter(|&item| available(item))
        .map(|item| Row::Action {
            item,
            enabled: true,
        })
        .collect()
}

/// The guide's full context menu for a program. `recording` is the current
/// recording action, and `enabled` says which actions the app can perform.
pub fn program_menu(
    program: Program,
    catchup_days: u8,
    now: i32,
    recording: Option<MenuItem>,
    enabled: impl Fn(MenuItem) -> bool,
) -> Vec<Row> {
    use MenuItem::*;
    let action = |item| Row::Action {
        item,
        enabled: enabled(item),
    };
    let mut rows = vec![
        action(Search),
        action(Settings),
        Row::Heading(Heading::Program),
    ];
    rows.extend(
        program_actions(program, catchup_days, now)
            .into_iter()
            .filter(|item| !matches!(item, Record | Description))
            .chain(recording)
            .chain([Description])
            .map(action),
    );
    rows.push(Row::Heading(Heading::Channel));
    rows.extend(CHANNEL_ACTIONS.map(action));
    rows.push(action(ChannelActions));
    rows.push(Row::Heading(Heading::Group));
    rows.extend(GROUP_ACTIONS.map(action));
    rows.extend(CHANNEL_ORDER_ACTIONS.map(action));
    rows
}

#[cfg(test)]
mod tests {
    use super::MenuItem::*;
    use super::*;

    const DAY: i32 = 24 * 60;
    const LIVE: Program = Program {
        start: -10,
        end: 50,
    };
    const ENDED: Program = Program {
        start: -120,
        end: -60,
    };
    const FUTURE: Program = Program { start: 60, end: 90 };

    #[test]
    fn standalone_menus_focus_the_first_applicable_action() {
        let rows = channel_menu(Some(RecordNow), Some(false), Some(true), |item| {
            item == ReorderChannels
        });
        let mut menu = Menu::new(
            rows,
            Target::Channel {
                channel: "channel-a".into(),
                program: LIVE,
                offset: 0,
            },
            ListId::All,
        );
        assert_eq!(
            menu.rows[menu.rows.len() - 2..],
            [
                Row::Action {
                    item: ReorderChannels,
                    enabled: true
                },
                Row::Action {
                    item: SortChannels,
                    enabled: false
                },
            ],
        );
        assert_eq!(menu.focused(), Some(ToggleFavorite));
        menu.move_focus(1);
        assert_eq!(menu.focused(), Some(RenameChannel));
        menu.move_focus(1);
        assert_eq!(menu.focused(), Some(ResetChannelName));
        menu.move_focus(1);
        assert_eq!(menu.focused(), Some(RecordNow));
        menu.move_focus(1);
        assert_eq!(
            menu.focused(),
            Some(AssignEpg),
            "skips the unavailable window"
        );
        assert!(!menu.rows.iter().any(|row| matches!(
            row,
            Row::Action {
                item: Description | ManageFavorites,
                ..
            }
        )));

        let rows = group_options(|item| matches!(item, SortChannels | ReorderChannels));
        let menu = Menu::new(
            rows,
            Target::Group(GroupMenuKind::Options(GroupMenuEntry::Heading)),
            ListId::All,
        );
        assert_eq!(menu.focused(), Some(ReorderChannels));
    }

    #[test]
    fn channel_order_controls_end_the_timeline_menu() {
        let rows = program_menu(LIVE, 0, 0, Some(Record), |_| true);
        assert_eq!(
            rows[rows.len() - 2..],
            [ReorderChannels, SortChannels].map(|item| Row::Action {
                item,
                enabled: true
            })
        );
    }

    #[test]
    fn program_actions_follow_the_observed_matrix() {
        assert_eq!(
            program_actions(LIVE, 3, 0),
            [StartFromBeginning, Record, Description]
        );
        assert_eq!(program_actions(LIVE, 0, 0), [Record, Description]);
        assert_eq!(
            program_actions(ENDED, 3, 0),
            [StartFromBeginning, Description]
        );
        assert_eq!(program_actions(ENDED, 0, 0), [Description]);
        assert_eq!(program_actions(FUTURE, 3, 0), [Description]);
    }

    #[test]
    fn actions_follow_the_guide_now() {
        let p = Program { start: 30, end: 60 };
        assert_eq!(program_actions(p, 3, 0), [Description], "upcoming");
        assert_eq!(program_actions(p, 3, 45)[0], StartFromBeginning);
        assert!(program_actions(p, 0, 45).contains(&Record));
        assert_eq!(
            program_actions(p, 0, 90),
            [Description],
            "ended, no archive"
        );
    }

    #[test]
    fn programs_older_than_the_archive_lose_playback() {
        let old = Program {
            start: -4 * DAY,
            end: -4 * DAY + 30,
        };
        assert!(!program_actions(old, 3, 0).contains(&StartFromBeginning));
    }

    #[test]
    fn focus_follows_a_recording_action_then_skips_non_actions_if_it_leaves() {
        let make_rows = |recording| program_menu(LIVE, 3, 0, recording, |_| true);
        let mut menu = Menu::new(
            make_rows(Some(Record)),
            Target::Program {
                channel: "channel-a".into(),
                program: LIVE,
                offset: 0,
            },
            ListId::All,
        );
        for _ in 0..3 {
            menu.move_focus(1);
        }
        assert_eq!(menu.focused(), Some(Record));
        menu.replace_rows(make_rows(Some(StopRecording)));
        assert_eq!(menu.focused(), Some(StopRecording));
        menu.replace_rows(make_rows(None));
        assert_eq!(menu.focused(), Some(Description));
    }

    #[test]
    fn sections_come_in_order_and_headings_never_take_focus() {
        let rows = program_menu(LIVE, 3, 0, Some(Record), |_| true);
        let headings: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::Heading(_)))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(headings.len(), 3);
        assert_eq!(
            rows[0],
            Row::Action {
                item: Search,
                enabled: true
            }
        );
        assert_eq!(rows[2], Row::Heading(Heading::Program));
        let mut m = Menu::new(
            rows,
            Target::Program {
                channel: "channel-a".into(),
                program: LIVE,
                offset: 0,
            },
            ListId::All,
        );
        assert_eq!(m.focused(), Some(Search));
        m.move_focus(1);
        m.move_focus(1);
        assert_eq!(
            m.focused(),
            Some(StartFromBeginning),
            "skipped the program heading"
        );
    }

    #[test]
    fn focus_skips_disabled_actions_and_stops_at_the_ends() {
        let only = |i| matches!(i, Description | ToggleFavorite);
        let mut m = Menu::new(
            program_menu(FUTURE, 0, 0, None, only),
            Target::Program {
                channel: "channel-a".into(),
                program: FUTURE,
                offset: 0,
            },
            ListId::All,
        );
        assert_eq!(m.focused(), Some(Description));
        m.move_focus(-1);
        assert_eq!(m.focused(), Some(Description), "nothing enabled above");
        m.move_focus(1);
        assert_eq!(m.focused(), Some(ToggleFavorite));
        m.move_focus(1);
        assert_eq!(m.focused(), Some(ToggleFavorite), "nothing enabled below");
        assert_eq!(m.action_at(0), None, "disabled");
        assert_eq!(m.action_at(2), None, "a heading");
    }
    #[test]
    fn zero_movement_is_a_noop_for_nonfocusable_and_ordinary_menus() {
        for rows in [
            vec![Row::Heading(Heading::Program)],
            vec![Row::Action {
                item: MenuItem::Search,
                enabled: false,
            }],
            vec![Row::Action {
                item: MenuItem::Search,
                enabled: true,
            }],
        ] {
            let mut menu = Menu::new(
                rows,
                Target::Group(GroupMenuKind::Options(GroupMenuEntry::Heading)),
                ListId::All,
            );
            let before = menu.clone();
            menu.move_focus(0);
            assert_eq!(menu, before);
        }
    }
}

#[cfg(test)]
mod airing_tests {
    use super::*;

    #[test]
    fn a_menu_stays_on_its_program_only_at_the_same_airing_and_offset() {
        let program = |start, end| Program { start, end };
        let opened = (program(60, 120), 0);
        assert!(still_on_program(opened, (program(60, 120), 0)));
        for now in [
            (program(60, 180), 0),
            (program(0, 120), 0),
            (program(60, 120), 30),
        ] {
            assert!(!still_on_program(opened, now), "{now:?}");
        }
    }
}
