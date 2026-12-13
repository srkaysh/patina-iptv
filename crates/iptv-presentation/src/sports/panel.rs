//! What a Sports panel on the shared context menu is about.

use iptv_core::sports::{EventKey, LeagueKey, TeamKey};

use super::{Absence, GroupKey};
use crate::menu::Row;

/// The subject of a Sports panel. The Sports hub supplies its rows; the
/// context menu shows them like any other menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Panel {
    /// A game, with the team row it was opened from, if any.
    Game {
        event: EventKey,
        team: Option<TeamKey>,
        channel_page: usize,
    },
    /// The viewer rejected the last proposed channel.
    CandidatesExhausted(EventKey),
    /// A viewer-confirmed airing in a game panel.
    ChannelAnswer { event: EventKey, channel: u64 },
    /// A team with a certified absence in the displayed window.
    Absence(Absence),
    /// The question before removing a team or a league from Favorites.
    Unfollow(Follow),
    /// A group's options in the groups column.
    Group(GroupKey),
    /// A team's options, opened from its row or from a game.
    Team {
        team: TeamKey,
        game: Option<EventKey>,
    },
    /// Review or save all unique channel matches for a league.
    TeamChannels(LeagueKey),
    /// Select a preferred team feed without changing airing verification.
    PreferredChannel { team: TeamKey, page: usize },
    /// The hidden leagues and teams, to show again.
    Hidden,
}

/// A Favorites entry: a team or a league.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Follow {
    Team(TeamKey),
    League(LeagueKey),
}

/// How sure the app is that a channel shows a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelTag {
    /// The guide's listing is confirmed to be this game.
    Verified,
    /// The channel might be showing it.
    NotVerified,
    /// The viewer said it is, on this TV ("Yes, keep watching").
    Confirmed,
}

/// Viewer preferences for ordering a game's matching channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelRank {
    pub trusted: bool,
    pub preferred: bool,
    pub pinned: bool,
    pub mapping: Option<iptv_core::sports::mappings::Priority>,
    pub favorite: bool,
    pub plays: u32,
    pub number: Option<u32>,
}

/// Orders trusted airings first, then preferred team feeds, favorites, play frequency and channel number.
pub fn rank_channels<T>(channels: &mut [T], rank: impl Fn(&T) -> ChannelRank) {
    use std::cmp::Reverse;
    channels.sort_by_cached_key(|channel| {
        let ChannelRank {
            trusted,
            preferred,
            pinned,
            mapping,
            favorite,
            plays,
            number,
        } = rank(channel);
        (
            !trusted,
            !pinned,
            match mapping {
                Some(iptv_core::sports::mappings::Priority::Preferred) => 0,
                None if preferred => 1,
                Some(iptv_core::sports::mappings::Priority::Fallback) => 2,
                None => 3,
                Some(iptv_core::sports::mappings::Priority::Ignore) => 4,
            },
            !preferred,
            !favorite,
            Reverse(plays),
            number.is_none(),
            number,
        )
    });
}

/// One row's text in a panel another feature supplies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelLine {
    /// The row's main text.
    pub title: String,
    /// A second line, or empty.
    pub subtitle: String,
    /// Short text in a well before the title: a channel number, initials.
    pub well: Option<String>,
    /// How sure the channel row is.
    pub tag: Option<PanelTag>,
    /// What OK does on this row. Rows without one use the panel's own.
    pub hint: Option<String>,
    /// Whether the title may take more than one line.
    pub wraps: bool,
}

/// The rows of a Sports panel, which the Sports hub supplies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelRows {
    /// The small line above the title: league and status.
    pub kicker: String,
    /// The panel's title.
    pub title: String,
    /// Both team labels when the panel describes a matchup.
    pub matchup: Option<super::MatchupLabels>,
    /// The short state line and any explicitly revealed score.
    pub state: Option<String>,
    pub score: Option<String>,
    /// Preferred initial action, when it differs from the first action.
    pub initial: Option<crate::menu::SportsItem>,
    /// The rows in order, each with its text.
    pub rows: Vec<(Row, PanelLine)>,
}

/// What a Sports panel does after one of its rows is chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelOutcome {
    /// The choice is done: the menu closes.
    Close,
    /// The panel stays open with its rows brought up to date.
    Stay,
    /// Another panel opens; Back returns to this one.
    Open(Panel),
    /// Changes the channel page in place and focuses its first action.
    ChangeChannelPage(Panel, Option<crate::menu::SportsItem>),
    /// Returns to the panel this one was opened from.
    Back,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sports_channels_rank_by_trust_favorites_play_count_then_number() {
        // The viewer's confirmed channel receives the same trust as guide evidence.
        let rank = |trusted, favorite, plays, number| ChannelRank {
            trusted,
            preferred: false,
            pinned: false,
            mapping: None,
            favorite,
            plays,
            number,
        };
        let mut entries = [
            ("unverified favorite", rank(false, true, 20, Some(1))),
            ("unverified", rank(false, false, 30, Some(2))),
            ("number 22", rank(true, false, 4, Some(22))),
            ("without a number", rank(true, false, 4, None)),
            ("number 18", rank(true, false, 4, Some(18))),
            ("frequently played", rank(true, false, 6, Some(29))),
            ("favorite", rank(true, true, 0, Some(36))),
        ];
        rank_channels(&mut entries, |(_, rank)| *rank);
        assert_eq!(
            entries.map(|(name, _)| name),
            [
                "favorite",
                "frequently played",
                "number 18",
                "number 22",
                "without a number",
                "unverified favorite",
                "unverified",
            ]
        );
    }

    #[test]
    fn verified_feeds_outrank_unverified_preferences() {
        use iptv_core::sports::mappings::Priority::*;
        let mut rows = [
            (false, Some(Preferred)),
            (true, None),
            (true, Some(Fallback)),
            (true, Some(Preferred)),
        ];
        rank_channels(&mut rows, |&(trusted, mapping)| ChannelRank {
            trusted,
            mapping,
            preferred: false,
            pinned: false,
            favorite: false,
            plays: 0,
            number: None,
        });
        assert_eq!(
            rows,
            [
                (true, Some(Preferred)),
                (true, Some(Fallback)),
                (true, None),
                (false, Some(Preferred))
            ]
        );
    }
}
