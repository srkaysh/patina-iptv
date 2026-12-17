//! Native-independent Sports guide rows, focus and timeline.

pub mod channel_row;
pub mod editions;
mod focus;
mod lineup;
pub mod matching_health;
mod panel;
pub mod reminders;
pub mod score_privacy;
mod timeline;
pub mod watching;

pub use watching::looks_scored;

use std::collections::{BTreeMap, BTreeSet};

use iptv_core::sports::{Event, EventStatus, Interval, LeagueKey, Matchup, Team, TeamKey};

pub use focus::Focus;
pub use lineup::*;
pub use panel::{
    ChannelRank, Follow, Panel, PanelLine, PanelOutcome, PanelRows, PanelTag, rank_channels,
};
pub use timeline::{Coverage, Timeline};

/// A Sports destination whose identity survives changes in labels or ordering.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupKey {
    /// The default overview of games today.
    Today,
    /// Sports, leagues, teams and editions followed by the viewer.
    Following,
    /// A canonical league.
    League(LeagueKey),
    /// A temporary tournament edition.
    Edition(String),
}

/// The row on which a game's focus originated.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    /// Timed fixtures with a given canonical participant.
    Team(TeamKey),
    /// A covered day without a game for a team that can also have future game rows.
    IdleTeam(TeamKey),
    /// Timed fixtures whose participants do not resolve to canonical teams.
    Unresolved,
    /// Fixtures without a known start, shown outside the time grid.
    Unscheduled,
}

pub use iptv_core::sports::leagues::AbsenceReason;

impl RowKey {
    /// The participant or idle team identified by this row.
    pub fn team(&self) -> Option<&TeamKey> {
        match self {
            Self::Team(team) | Self::IdleTeam(team) => Some(team),
            Self::Unresolved | Self::Unscheduled => None,
        }
    }
}

/// A roster team's absence in one league and exact displayed interval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Absence {
    pub team: Team,
    pub league: LeagueKey,
    pub interval: Interval,
    pub reason: AbsenceReason,
}

impl Absence {
    /// The row identity for this absence, independent of future games.
    pub fn row_key(&self) -> RowKey {
        if self.reason == AbsenceReason::NoGameTonight {
            RowKey::IdleTeam(self.team.key.clone())
        } else {
            RowKey::Team(self.team.key.clone())
        }
    }
}

/// Games arranged under a shared team in a particular group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// Stable focus identity within a group.
    pub key: RowKey,
    /// A team's display name and initials where resolved.
    pub team: Option<&'a Team>,
    /// Read-only games from the owning snapshot, sorted by time then identity.
    pub events: Vec<&'a Event>,
    /// Certified absence, when there is no game on the row.
    pub absence: Option<&'a Absence>,
}

/// Projects the selected group's events into keyed rows, sharing each timed fixture
/// across all of its participating teams and putting TBD events on one strip.
pub fn rows(events: &[Event]) -> Vec<Row<'_>> {
    rows_with_absences(events, &[])
}

/// Projects games and certified team absences onto the same focusable rows.
pub fn rows_with_absences<'a>(events: &'a [Event], absences: &'a [Absence]) -> Vec<Row<'a>> {
    let mut by_key = BTreeMap::new();
    for event in events {
        if event.interval.is_none() {
            push(&mut by_key, RowKey::Unscheduled, None, event);
        } else if event.participants.is_empty() {
            push(&mut by_key, RowKey::Unresolved, None, event);
        } else {
            for team in &event.participants {
                push(
                    &mut by_key,
                    RowKey::Team(team.key.clone()),
                    Some(team),
                    event,
                );
            }
        }
    }
    for absence in absences {
        let team = &absence.team;
        let key = absence.row_key();
        by_key.entry(key.clone()).or_insert_with(|| Row {
            key,
            team: Some(team),
            events: Vec::new(),
            absence: Some(absence),
        });
    }

    let mut rows: Vec<_> = by_key.into_values().collect();
    rows.sort_by_cached_key(|row| {
        (
            row.team.is_none(),
            row.team.map(|team| team.name.to_lowercase()),
        )
    });
    for row in &mut rows {
        row.events.sort_by_key(|event| (event.interval, &event.key));
        let mut seen = BTreeSet::new();
        row.events.retain(|event| seen.insert(&event.key));
    }
    rows
}

/// How the hub orders a group's rows: the fan's teams first, then teams
/// playing now, then by kickoff, then teams with no game in view.
/// Teams of the same standing keep their order. Two saved teams
/// both playing keep kickoff order between them.
pub fn order_rows(rows: &mut [Row<'_>], favorites: &BTreeSet<TeamKey>, now: i64) {
    rows.sort_by_cached_key(|row| {
        let favorite = row.key.team().is_some_and(|team| favorites.contains(team));
        let matchday = row.events.first().is_some_and(|event| {
            iptv_core::sports::leagues::Schedule::for_league(&event.league.0).followed_matchday
        });
        let live = row.events.iter().find(|event| {
            if matchday
                && matches!(
                    event.status,
                    EventStatus::Live | EventStatus::Postponed | EventStatus::Canceled
                )
            {
                return event.status == EventStatus::Live;
            }
            event.status != iptv_core::sports::EventStatus::Final
                && event
                    .interval
                    .is_some_and(|interval| interval.contains(now))
        });
        let next = row
            .events
            .iter()
            .filter(|event| {
                !matchday || matches!(event.status, EventStatus::Scheduled | EventStatus::Unknown)
            })
            .filter_map(|event| event.interval)
            .filter(|interval| interval.start() >= now)
            .map(|interval| interval.start())
            .min();
        let (standing, kickoff) = match (live, next) {
            (Some(event), _) => (0, event.interval.map_or(i64::MAX, |i| i.start())),
            (None, Some(kickoff)) => (1, kickoff),
            (None, None) if row.events.is_empty() => (3, i64::MAX),
            (None, None) => {
                let finished = row
                    .events
                    .iter()
                    .filter(|event| matchday && event.status == EventStatus::Final)
                    .filter_map(|event| event.interval.map(Interval::start))
                    .min();
                (2, finished.unwrap_or(i64::MAX))
            }
        };
        (row.team.is_none(), !favorite, standing, kickoff)
    });
}

fn push<'a>(
    rows: &mut BTreeMap<RowKey, Row<'a>>,
    key: RowKey,
    team: Option<&'a Team>,
    event: &'a Event,
) {
    rows.entry(key.clone())
        .or_insert_with(|| Row {
            key,
            team,
            events: Vec::new(),
            absence: None,
        })
        .events
        .push(event);
}

/// Viewer-controlled policy for every surface before deliberate playback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scores {
    /// Keep scores and score-derived presentation out of labels.
    #[default]
    Hidden,
    /// Show normalized scores, when recorded.
    Visible,
}

impl Scores {
    /// The score pair an interface can show or announce.
    pub fn for_event(self, event: &Event) -> Option<[u16; 2]> {
        match self {
            Self::Hidden => None,
            Self::Visible => event.matchup(&[]).scores(),
        }
    }
}

/// A score-safe composed title using only normalized participant names.
/// Empty names yield an empty string so the view can use a localized fallback.
pub fn event_title(event: &Event) -> String {
    matchup_title(event.matchup(&[]))
}

/// Formats the published team order independently of score visibility.
pub fn matchup_title(matchup: Matchup<'_>) -> String {
    fit_matchup(matchup, false, |_| true)
}

/// Fits a complete pair in league display order, using the caller's text metrics.
/// If even the smallest pair needs more room, the caller receives both sides intact.
pub fn fit_matchup(matchup: Matchup<'_>, two_lines: bool, fits: impl Fn(&str) -> bool) -> String {
    fit_matchup_names(matchup, MatchupLayout::Names(two_lines), fits)
}

/// Fits a timeline cell, where only short names and codes can use two lines.
pub fn fit_timeline_matchup(matchup: Matchup<'_>, fits: impl Fn(&str) -> bool) -> String {
    fit_matchup_names(matchup, MatchupLayout::Timeline, fits)
}

/// Team labels in league display order for surfaces that fit them after layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchupLabels([Team; 2]);

impl MatchupLabels {
    /// Capture the two participants and their display order without their scores.
    pub fn new(matchup: Matchup<'_>) -> Option<Self> {
        Some(Self(matchup.display_pair()?.map(|side| side.team.clone())))
    }

    /// A panel title can use up to two lines.
    pub fn panel_title(&self, fits: impl Fn(&str) -> bool) -> String {
        self.fit(MatchupLayout::Names(true), fits)
    }

    /// A play-bar title has one line, with dots between codes.
    pub fn compact_title(&self, fits: impl Fn(&str) -> bool) -> String {
        self.fit(MatchupLayout::Compact, fits)
    }

    /// A live tile stacks the short names or shows both codes on one line.
    pub fn tile_title(&self, fits: impl Fn(&str) -> bool) -> String {
        self.fit(MatchupLayout::Tile, fits)
    }

    fn fit(&self, layout: MatchupLayout, fits: impl Fn(&str) -> bool) -> String {
        fit_team_pair(self.0.each_ref(), layout, fits).unwrap_or_else(|| join_team_names(&self.0))
    }
}

enum MatchupLayout {
    Names(bool),
    Timeline,
    Compact,
    Tile,
}

#[derive(Clone, Copy)]
enum Lines {
    Inline(&'static str),
    InlineOrStacked(&'static str),
    Stacked,
}

fn fit_matchup_names(
    matchup: Matchup<'_>,
    layout: MatchupLayout,
    fits: impl Fn(&str) -> bool,
) -> String {
    matchup
        .display_pair()
        .and_then(|pair| fit_team_pair(pair.map(|side| side.team), layout, fits))
        .unwrap_or_else(|| join_team_names(matchup.teams()))
}

fn fit_team_pair(
    teams: [&Team; 2],
    layout: MatchupLayout,
    fits: impl Fn(&str) -> bool,
) -> Option<String> {
    const DASH: &str = " – ";
    const DOT: &str = " · ";
    use Lines::{Inline, InlineOrStacked, Stacked};

    let full = teams.map(|team| team.name.trim());
    let short = teams.map(team_short_name);
    let abbreviated = teams.map(team_code);
    let complete_codes = abbreviated.iter().all(Option::is_some);
    let codes = [0, 1].map(|i| abbreviated[i].as_deref().unwrap_or(short[i]));
    let lines = match layout {
        MatchupLayout::Names(false) => [Some(Inline(DASH)); 3],
        MatchupLayout::Names(true) => [Some(InlineOrStacked(DASH)); 3],
        MatchupLayout::Timeline => [
            Some(Inline(DASH)),
            Some(InlineOrStacked(DASH)),
            Some(InlineOrStacked(DASH)),
        ],
        MatchupLayout::Compact => [
            Some(Inline(DASH)),
            Some(Inline(DASH)),
            complete_codes.then_some(Inline(DOT)),
        ],
        MatchupLayout::Tile => [None, Some(Stacked), complete_codes.then_some(Inline(DOT))],
    };
    let mut smallest = None;
    for (names, lines) in [full, short, codes].into_iter().zip(lines) {
        let (Some(lines), [first, second]) = (lines, names) else {
            continue;
        };
        if first.is_empty() || second.is_empty() || (names != full && first == second) {
            continue;
        }
        if let Inline(separator) | InlineOrStacked(separator) = lines {
            let joined = format!("{first}{separator}{second}");
            if fits(&joined) {
                return Some(joined);
            }
            smallest = Some(joined);
        }
        if matches!(lines, Stacked | InlineOrStacked(_)) {
            let stacked = format!("{first}\n{second}");
            if fits(&stacked) {
                return Some(stacked);
            }
            smallest = Some(stacked);
        }
    }
    smallest
}

fn join_team_names(teams: &[Team]) -> String {
    teams
        .iter()
        .map(|team| team.name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(" – ")
}

/// The supplied short name, or the full name when the team has no short name.
pub fn team_short_name(team: &Team) -> &str {
    team.short_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| team.name.trim())
}

/// A badge uses a complete, normalized code from the roster or fixture provider.
pub fn team_code(team: &Team) -> Option<String> {
    let code = team.initials.trim().to_uppercase();
    ((2..=5).contains(&code.chars().count()) && code.chars().all(char::is_alphanumeric))
        .then_some(code)
}

#[cfg(test)]
mod matchup_tests {
    use super::*;
    use iptv_core::sports::{EventKey, EventStatus, VenueRole};

    #[test]
    fn both_sides_survive_fit_in_the_leagues_order() {
        let team = |name: &str, short: &str, code: &str| Team {
            key: TeamKey(code.into()),
            name: name.into(),
            initials: code.into(),
            short_name: Some(short.into()),
        };
        let event = Event {
            key: EventKey("generated".into()),
            league: LeagueKey("premier-league".into()),
            participants: vec![
                team(
                    "Northern Cascades Metropolitan Thunderbirds",
                    "Thunderbirds",
                    "nCMT",
                ),
                team(
                    "Southwestern Copper Valley Mountaineers",
                    "Mountaineers",
                    "SCVM",
                ),
            ],
            interval: None,
            status: EventStatus::Scheduled,
            scores: None,
        };
        let matchup = event.matchup(&[VenueRole::Away, VenueRole::Home]);
        let fit = |length| {
            move |caption: &str| caption.lines().all(|line| line.chars().count() <= length)
        };
        assert_eq!(
            matchup_title(matchup),
            "Southwestern Copper Valley Mountaineers – Northern Cascades Metropolitan Thunderbirds",
        );
        assert_eq!(
            fit_matchup(matchup, false, fit(30)),
            "Mountaineers – Thunderbirds"
        );
        assert_eq!(
            fit_matchup(matchup, true, fit(14)),
            "Mountaineers\nThunderbirds"
        );
        assert_eq!(fit_matchup(matchup, false, fit(12)), "SCVM – NCMT");
        assert_eq!(fit_matchup(matchup, true, fit(4)), "SCVM\nNCMT");
        assert_eq!(
            fit_timeline_matchup(matchup, fit(45)),
            "Mountaineers – Thunderbirds"
        );
        assert_eq!(
            fit_timeline_matchup(matchup, fit(14)),
            "Mountaineers\nThunderbirds"
        );
        assert_eq!(fit_timeline_matchup(matchup, fit(4)), "SCVM\nNCMT");
        let labels = MatchupLabels::new(matchup).unwrap();
        assert_eq!(labels.panel_title(fit(30)), "Mountaineers – Thunderbirds");
        assert_eq!(labels.tile_title(fit(14)), "Mountaineers\nThunderbirds");
        assert_eq!(labels.tile_title(fit(11)), "SCVM · NCMT");
        assert_eq!(labels.compact_title(fit(30)), "Mountaineers – Thunderbirds");
        assert_eq!(labels.compact_title(fit(11)), "SCVM · NCMT");
        assert_eq!(team_code(&event.participants[0]).as_deref(), Some("NCMT"));
    }
}

#[cfg(test)]
mod called_off_order_tests {
    use super::*;
    use iptv_core::sports::EventKey;

    /// Today's order, pinned for the report: outside a followed-matchday
    /// league, a called-off game still counts as its team's next kickoff.
    #[test]
    fn a_called_off_game_still_orders_its_team_by_its_start() {
        let game = |team: &str, start: i64, status| Event {
            key: EventKey(format!("generated-{team}")),
            league: LeagueKey("generated-league".into()),
            participants: vec![Team {
                key: TeamKey(team.into()),
                name: team.into(),
                initials: team.into(),
                short_name: None,
            }],
            interval: Interval::new(start, start + 3_600),
            status,
            scores: None,
        };
        let events = [
            game("aster", 2_000, EventStatus::Scheduled),
            game("birch", 1_000, EventStatus::Canceled),
        ];
        let mut ordered = rows(&events);
        order_rows(&mut ordered, &BTreeSet::new(), 0);
        let teams: Vec<_> = ordered
            .iter()
            .filter_map(|row| Some(row.team?.name.as_str()))
            .collect();
        assert_eq!(teams, ["birch", "aster"]);
    }
}
