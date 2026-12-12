//! Portable league metadata shared by guide classification and fixture adapters.

use super::TeamKey;
use super::profile::{
    COMPATIBILITY_GRAMMAR, COMPATIBILITY_TIMING, GuideGrammar, GuideLeagueScope, KickoffTiming,
    MatchupOrder, MatchupProfile, NameDecorations,
};
use crate::message::key;
use std::num::NonZeroU32;

/// The expected shape of a fixture in a league's schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventShape {
    /// A game with two opposing teams.
    TeamMatch,
    /// A tournament or session whose field need not contain two teams.
    Tournament,
    /// A race with a field of entrants.
    Race,
    /// A tournament draw containing individual matches.
    Draw,
}

/// Rollout and automatic overview discovery for the Sports hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubScope {
    /// Outside the current hub, search and follow rollout.
    Disabled,
    /// Available when selected, followed or needed for a focused score.
    OnDemand,
    /// Also included in automatic overview discovery after provider opt-in.
    DefaultOverview,
}

/// Endpoint identity and request budgets for ESPN fixtures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EspnLeague {
    /// Sport path segment.
    pub sport: &'static str,
    /// League path segment.
    pub league: &'static str,
    /// Enables schedule discovery for this endpoint after viewer consent.
    pub discovery_enabled: bool,
    /// Optional competition group in the scoreboard query.
    pub scoreboard_group: Option<u16>,
    /// Maximum normalized fixtures per scoreboard date and the query's requested limit.
    pub scoreboard_limit: usize,
    /// Maximum scoreboard response bytes for transport and normalization.
    pub scoreboard_body_bytes: usize,
    /// Team directory query limit and maximum cached normalized teams.
    pub teams_limit: usize,
    /// Maximum retained scoreboard dates for this endpoint.
    pub cached_scoreboard_days: usize,
}

impl EspnLeague {
    /// Standard body budget for scoreboard and team directory responses.
    pub const STANDARD_BODY_BYTES: usize = 1024 * 1024;

    /// Catalog label for the endpoint's sport when the guide groups by sport.
    pub fn sport_name(self) -> Option<&'static str> {
        Some(match self.sport {
            "basketball" => key("Basketball"),
            "football" => key("American football"),
            "soccer" => key("Soccer"),
            "baseball" => key("Baseball"),
            "hockey" => key("Hockey"),
            _ => return None,
        })
    }
}

/// The stable key format used by a team's directory and saved preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamKeyNamespace {
    /// Directory rows use Patina slugs.
    LocalSlug,
    /// Directory rows use IDs from the named fixture provider and sport.
    ProviderId {
        /// Provider segment in saved fixture keys.
        provider: &'static str,
        /// Sport segment in saved fixture keys.
        sport: &'static str,
    },
}

impl TeamKeyNamespace {
    /// Expand a TSV key into its persisted team key.
    pub fn key(self, league: &str, id: &str) -> TeamKey {
        match self {
            Self::LocalSlug => TeamKey(format!("{league}:{id}")),
            Self::ProviderId { provider, sport } => TeamKey::fixture(provider, sport, league, id),
        }
    }

    /// The TSV key represented by a saved key in this namespace.
    pub fn id<'a>(self, league: &str, key: &'a TeamKey) -> Option<&'a str> {
        match self {
            Self::LocalSlug => key
                .0
                .split_once(':')
                .and_then(|(scope, id)| (scope == league && !id.is_empty()).then_some(id)),
            Self::ProviderId { provider, sport } => key.fixture_id(provider, sport, league),
        }
    }
}

/// One roster row. Season bounds are inclusive and use the directory's season numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamEntry {
    /// Unqualified identity in the directory namespace.
    pub key: &'static str,
    /// Full display name.
    pub name: &'static str,
    /// Short display code.
    pub initials: &'static str,
    /// Pipe-separated, folded exact aliases.
    pub aliases: &'static str,
    /// Optional group, such as a conference.
    pub group: Option<&'static str>,
    /// Optional subdivision within the group.
    pub subgroup: Option<&'static str>,
    /// First season of membership, if bounded.
    pub first_season: Option<u16>,
    /// Last season of membership, if bounded.
    pub last_season: Option<u16>,
}

impl TeamEntry {
    fn parse(row: &'static str) -> Option<Self> {
        let mut fields = row.split('\t');
        let key = fields.next()?;
        let name = fields.next()?;
        let initials = fields.next()?;
        let aliases = fields.next()?;
        let mut optional = || fields.next().filter(|field| !field.is_empty());
        let group = optional();
        let subgroup = optional();
        let first_season = optional().map(str::parse).transpose().ok()?;
        let last_season = optional().map(str::parse).transpose().ok()?;
        (fields.next().is_none()
            && !key.is_empty()
            && !name.is_empty()
            && !initials.is_empty()
            && (group.is_some() || subgroup.is_none())
            && first_season
                .zip(last_season)
                .is_none_or(|(first, last)| first <= last))
        .then_some(Self {
            key,
            name,
            initials,
            aliases,
            group,
            subgroup,
            first_season,
            last_season,
        })
    }

    /// Whether this team is a member in the given season.
    pub fn in_season(self, season: u16) -> bool {
        self.first_season.is_none_or(|first| season >= first)
            && self.last_season.is_none_or(|last| season <= last)
    }
}

/// A shipped team directory and the expected size of its active roster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamRoster {
    /// Key, name, initials, aliases, then optional group, subgroup and season bounds.
    pub tsv: &'static str,
    /// How TSV keys are represented in persisted data.
    pub namespace: TeamKeyNamespace,
    /// Season represented by the active roster. Unversioned directories use every row.
    pub season: Option<u16>,
    /// Expected team count for the active roster.
    pub expected_teams: usize,
    /// Folded terms too broad to identify a roster member even on a thin slate.
    pub ambiguous_names: &'static [&'static str],
    /// Retain per-listing dismissals saved before this roster shipped.
    pub legacy_guide_dismissals: bool,
}

impl TeamRoster {
    /// Season-bound provider IDs can be superseded by a current fixture.
    pub const fn has_seasonal_provider_ids(self) -> bool {
        self.season.is_some() && matches!(self.namespace, TeamKeyNamespace::ProviderId { .. })
    }

    fn rows(self) -> impl Iterator<Item = &'static str> {
        self.tsv
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
    }

    /// All known teams, including retained keys for past season members.
    pub fn entries(self) -> impl Iterator<Item = TeamEntry> {
        self.rows().filter_map(TeamEntry::parse)
    }

    /// Resolve a persisted key even when the team has left the current roster.
    pub fn entry_for_key(self, league: &str, key: &TeamKey) -> Option<TeamEntry> {
        let id = self.namespace.id(league, key)?;
        self.entries().find(|entry| entry.key == id)
    }

    /// Teams in the shipped season. Aliases are resolved against this whole roster.
    pub fn active_entries(self) -> impl Iterator<Item = TeamEntry> {
        self.entries()
            .filter(move |entry| self.season.is_none_or(|season| entry.in_season(season)))
    }
}

/// Roster scope for rows without a game in the displayed range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyRows {
    /// Keep covered empty rows for the whole roster in the league tab.
    AllTeams,
    /// Keep covered empty rows for followed teams.
    FollowedTeams,
    /// Show rows only for teams with a game.
    ScheduledTeams,
}

/// What a covered schedule establishes about an idle team.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AbsenceReason {
    /// The league identifies an empty browsing week as a bye.
    CertifiedBye,
    /// The day is covered and the team has no game tonight.
    NoGameTonight,
    /// The displayed window has no game for the team.
    #[default]
    NoGame,
}

/// Local-day horizons and empty-row policy for Sports browsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// Local calendar days to display after the end of today.
    pub displayed_days_after_today: u16,
    /// The local midnight ending the request, in days from today's start.
    pub look_ahead_days_from_today: u16,
    /// Teams eligible for a certified empty row.
    pub empty_rows: EmptyRows,
    /// Retain saved club rows while loading and rank the slate by match state.
    pub followed_matchday: bool,
    /// Keep idle followed clubs visible without complete coverage and show their fresh
    /// next fixture in the row and club panel. Absence claims still require coverage.
    pub next_fixture_for_idle_club: bool,
    /// Offer a jump to the next known fixture day after a certified empty league week.
    pub jump_to_next_fixture_day: bool,
    /// Wording and time scope for a covered agenda absence.
    pub absence_reason: AbsenceReason,
}

impl Schedule {
    /// Compatibility horizons for league discovery and unknown league keys.
    pub const DEFAULT: Self = Self {
        displayed_days_after_today: 6,
        look_ahead_days_from_today: 13,
        empty_rows: EmptyRows::ScheduledTeams,
        followed_matchday: false,
        next_fixture_for_idle_club: false,
        jump_to_next_fixture_day: false,
        absence_reason: AbsenceReason::NoGame,
    };

    /// The league's browsing policy, with shared horizons for unknown leagues.
    pub fn for_league(key: &str) -> Self {
        league(key).map_or(Self::DEFAULT, |league| league.schedule)
    }

    /// The shared envelope for groups that can show multiple hub leagues.
    pub fn overview() -> Self {
        LEAGUES
            .iter()
            .filter(|league| league.hub != HubScope::Disabled)
            .fold(Self::DEFAULT, |envelope, league| Self {
                displayed_days_after_today: envelope
                    .displayed_days_after_today
                    .max(league.schedule.displayed_days_after_today),
                look_ahead_days_from_today: envelope
                    .look_ahead_days_from_today
                    .max(league.schedule.look_ahead_days_from_today),
                ..envelope
            })
    }

    /// The technical ceiling shared by the request builder and fixture cache.
    pub const MAX_QUERY_SECONDS: i64 = 14 * 86_400;
}

/// Where an archive action starts playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayProfile {
    /// Start an archive at the fixture's start when it is in the programme.
    pub from_fixture_start: bool,
}

impl ReplayProfile {
    const DEFAULT: Self = Self {
        from_fixture_start: false,
    };

    /// The league's archive policy, with the shared default for unknown leagues.
    pub fn for_league(key: &str) -> Self {
        league(key).map_or(Self::DEFAULT, |entry| entry.replay)
    }
}

/// How a game's advance reminder is shown while Patina is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReminderNotice {
    /// Use the host's notification when available, with an in-app fallback.
    NativeNotification,
    /// Show a passive in-app toast.
    PassiveToast,
}

/// Fixture authority, editing and delivery for a league's reminders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReminderPolicy {
    /// Accept a fresh timed fixture involving a saved team without certified coverage.
    pub allow_fresh_fixture: bool,
    /// Cancel a reminder when a fresh fixture loses its start time or is canceled.
    pub cancel_when_time_unknown: bool,
    /// How the advance reminder is delivered.
    pub advance_notice: ReminderNotice,
    /// Offer Watch at kickoff when a verified live channel is available.
    pub offer_watch_at_kickoff: bool,
    /// Close the idle club's panel when the viewer saves or cancels a reminder.
    pub close_club_panel_on_edit: bool,
}

impl ReminderPolicy {
    const DEFAULT: Self = Self {
        allow_fresh_fixture: false,
        cancel_when_time_unknown: false,
        advance_notice: ReminderNotice::NativeNotification,
        offer_watch_at_kickoff: true,
        close_club_panel_on_edit: false,
    };

    /// The league's reminder policy, including the compatibility policy for unknown leagues.
    pub fn for_league(key: &str) -> Self {
        league(key).map_or(Self::DEFAULT, |entry| entry.reminders)
    }
}

/// The league-specific term for a game's official start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameStart {
    /// Football-style kickoff.
    Kickoff,
    /// Basketball tip-off.
    TipOff,
    /// Generic game start.
    #[default]
    Generic,
}

/// Stable league metadata. Display surfaces translate league names separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct League {
    /// Patina's provider-independent league key.
    pub key: &'static str,
    /// Catalog key for the league display name.
    pub name: &'static str,
    /// Status wording for a finished fixture.
    pub finished_label: FinishedLabel,
    /// Noun used when referring to this league's fixtures.
    pub game_noun: GameNoun,
    /// Local directory of stable team identities.
    pub roster: Option<TeamRoster>,
    /// ESPN endpoint identity, where the league has one.
    pub espn: Option<EspnLeague>,
    /// Whether the hub admits this league and discovers it in an overview.
    pub hub: HubScope,
    /// Display, fixture look-ahead and roster-row settings.
    pub schedule: Schedule,
    /// Scheduled extent when no more specific extent can be presented.
    pub typical_minutes: i64,
    /// Archive playback and panel policy.
    pub replay: ReplayProfile,
    /// Fixture authority, editing and delivery for reminders.
    pub reminders: ReminderPolicy,
    /// Expected schedule structure.
    pub shape: EventShape,
    /// Matchup display, grammar and timing policy.
    pub matchup: MatchupProfile,
    /// The localizable term for the official start.
    pub game_start: GameStart,
}

impl League {
    /// Leagues whose canonical team directories can establish exact game identity.
    pub fn supports_exact_team_identity(&self) -> bool {
        self.roster.is_some()
    }
}

/// Wording for a completed fixture's status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinishedLabel {
    /// The shared status for a completed game.
    #[default]
    Final,
    /// The soccer status for a completed match.
    FullTime,
}

impl FinishedLabel {
    /// The league's finished label, with the shared label for unknown leagues.
    pub fn for_league(key: &str) -> Self {
        league(key).map_or(Self::default(), |league| league.finished_label)
    }
}

/// Wording for a fixture in a league's labels and counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameNoun {
    /// Game or games.
    #[default]
    Game,
    /// Match or matches.
    Match,
}

impl GameNoun {
    /// The league's fixture noun, with the shared noun for unknown leagues.
    pub fn for_league(key: &str) -> Self {
        league(key).map_or(Self::default(), |league| league.game_noun)
    }
}

const fn espn(sport: &'static str, league: &'static str, discovery_enabled: bool) -> EspnLeague {
    EspnLeague {
        sport,
        league,
        discovery_enabled,
        scoreboard_group: None,
        scoreboard_limit: 64,
        scoreboard_body_bytes: EspnLeague::STANDARD_BODY_BYTES,
        teams_limit: 40,
        // An eight-day browsing window needs at most eleven dates after padding.
        cached_scoreboard_days: 12,
    }
}

// Full Division I basketball slates can exceed 2 MiB before normalization.
const COLLEGE_BASKETBALL_BODY_BYTES: usize = 3 * 1024 * 1024;

pub(super) struct FixtureTeamNamespace {
    pub(super) provider: &'static str,
    pub(super) sport: &'static str,
    pub(super) canonical: &'static str,
    pub(super) legacy: &'static str,
}

// College football team keys use the provider's feed slug. The old league
// segment is retained for reading saved keys and reproducing guide hashes.
pub(super) const COLLEGE_FOOTBALL_TEAM_NAMESPACE: FixtureTeamNamespace = FixtureTeamNamespace {
    provider: "espn",
    sport: "football",
    canonical: "college-football",
    legacy: "ncaaf",
};

impl FixtureTeamNamespace {
    pub(super) fn for_scope(provider: &str, sport: &str, league: &str) -> Option<Self> {
        let namespace = COLLEGE_FOOTBALL_TEAM_NAMESPACE;
        (namespace.provider == provider
            && namespace.sport == sport
            && (namespace.canonical == league || namespace.legacy == league))
            .then_some(namespace)
    }
}

/// Canonical league key retained while FIFA World Cup discovery is paused.
pub const WORLD_CUP: &str = "world-cup";

/// League metadata. Endpoint identities are independent of provider consent and rollout.
pub const LEAGUES: &[League] = &[
    League {
        key: "nba",
        game_start: GameStart::TipOff,
        name: key("NBA"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: Some(TeamRoster {
            tsv: include_str!("nba-teams-v1.tsv"),
            namespace: TeamKeyNamespace::LocalSlug,
            season: None,
            expected_teams: 30,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        }),
        espn: Some(EspnLeague {
            cached_scoreboard_days: 20,
            ..espn("basketball", "nba", true)
        }),
        hub: HubScope::DefaultOverview,
        schedule: Schedule {
            empty_rows: EmptyRows::FollowedTeams,
            absence_reason: AbsenceReason::NoGameTonight,
            ..Schedule::DEFAULT
        },
        typical_minutes: 135,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile::compatibility(&[
            "nba basketball",
            "nba",
            "national basketball association",
        ]),
    },
    League {
        key: "nfl",
        game_start: GameStart::Kickoff,
        name: key("NFL"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: Some(TeamRoster {
            tsv: include_str!("nfl-teams-v1.tsv"),
            namespace: TeamKeyNamespace::LocalSlug,
            season: None,
            expected_teams: 32,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        }),
        espn: Some(EspnLeague {
            cached_scoreboard_days: 20,
            ..espn("football", "nfl", true)
        }),
        hub: HubScope::DefaultOverview,
        schedule: Schedule {
            empty_rows: EmptyRows::AllTeams,
            absence_reason: AbsenceReason::CertifiedBye,
            ..Schedule::DEFAULT
        },
        typical_minutes: 180,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile::compatibility(&[
            "nfl football",
            "nfl",
            "national football league",
        ]),
    },
    League {
        key: "mlb",
        game_start: GameStart::Generic,
        name: key("MLB"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: Some(TeamRoster {
            tsv: include_str!("mlb-teams-v1.tsv"),
            namespace: TeamKeyNamespace::ProviderId {
                provider: "espn",
                sport: "baseball",
            },
            season: None,
            expected_teams: 30,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        }),
        espn: Some(espn("baseball", "mlb", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 180,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile::compatibility(&["mlb", "major league baseball"]),
    },
    League {
        key: "ncaaf",
        game_start: GameStart::Generic,
        name: key("College football"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: Some(TeamRoster {
            tsv: include_str!("ncaaf-teams-v1.tsv"),
            namespace: TeamKeyNamespace::ProviderId {
                provider: COLLEGE_FOOTBALL_TEAM_NAMESPACE.provider,
                sport: COLLEGE_FOOTBALL_TEAM_NAMESPACE.sport,
            },
            season: Some(2026),
            expected_teams: 138,
            ambiguous_names: &[],
            legacy_guide_dismissals: true,
        }),
        espn: Some(EspnLeague {
            scoreboard_group: Some(80),
            ..espn(
                COLLEGE_FOOTBALL_TEAM_NAMESPACE.sport,
                COLLEGE_FOOTBALL_TEAM_NAMESPACE.canonical,
                true,
            )
        }),
        hub: HubScope::OnDemand,
        schedule: Schedule::DEFAULT,
        typical_minutes: 180,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::COLLEGE,
            scoped_roster_aliases: true,
            retain_provider_event: true,
            ..MatchupProfile::compatibility(&[
                "ncaa college football",
                "ncaa football",
                "ncaaf",
                "college football",
            ])
        },
    },
    League {
        key: "nhl",
        game_start: GameStart::Generic,
        name: key("NHL"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: Some(TeamRoster {
            tsv: include_str!("nhl-teams-v1.tsv"),
            namespace: TeamKeyNamespace::ProviderId {
                provider: "espn",
                sport: "hockey",
            },
            season: None,
            expected_teams: 32,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        }),
        espn: Some(espn("hockey", "nhl", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 150,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile::compatibility(&["nhl", "national hockey league"]),
    },
    League {
        key: "premier-league",
        game_start: GameStart::Kickoff,
        name: key("Premier League"),
        finished_label: FinishedLabel::FullTime,
        game_noun: GameNoun::Match,
        roster: Some(TeamRoster {
            tsv: include_str!("premier-league-teams-v1.tsv"),
            namespace: TeamKeyNamespace::ProviderId {
                provider: "espn",
                sport: "soccer",
            },
            season: Some(2026),
            expected_teams: 20,
            ambiguous_names: &[
                "afc",
                "albion",
                "athletic",
                "bri",
                "city",
                "fc",
                "for",
                "forest",
                "not",
                "palace",
                "rovers",
                "town",
                "united",
                "utd",
                "villa",
                "wanderers",
            ],
            legacy_guide_dismissals: true,
        }),
        espn: Some(espn("soccer", "eng.1", true)),
        hub: HubScope::OnDemand,
        schedule: Schedule {
            empty_rows: EmptyRows::FollowedTeams,
            followed_matchday: true,
            next_fixture_for_idle_club: true,
            jump_to_next_fixture_day: true,
            ..Schedule::DEFAULT
        },
        typical_minutes: 120,
        replay: ReplayProfile {
            from_fixture_start: true,
        },
        reminders: ReminderPolicy {
            allow_fresh_fixture: true,
            cancel_when_time_unknown: true,
            advance_notice: ReminderNotice::PassiveToast,
            offer_watch_at_kickoff: false,
            close_club_panel_on_edit: true,
        },
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            display_order: MatchupOrder::HomeFirst,
            timing: KickoffTiming {
                // A lead beyond the usual tolerance requires a published stop after kickoff.
                earlier_rounding: None,
                early_allowance: NonZeroU32::new(60 * 60),
                ..COMPATIBILITY_TIMING
            },
            grammar: &GuideGrammar {
                subtitle_replay_words: COMPATIBILITY_GRAMMAR.replay_words,
                ..COMPATIBILITY_GRAMMAR
            },
            guide_candidate_suffixes: &["", "football", "soccer"],
            allow_named_guide_candidates: true,
            verified_failover: true,
            show_match_guide_context: true,
            show_guide_candidate_count: true,
            prefer_guide_for_candidates: true,
            show_guide_listing_start: true,
            show_named_final_score: true,
            guide_cup_competitions: &[
                "FA Cup",
                "Football Association Cup",
                "League Cup",
                "UEFA Champions League",
                "Champions League",
                "UEFA Europa League",
                "Europa League",
                "UEFA Europa Conference League",
                "Europa Conference League",
                "UEFA Conference League",
                "Conference League",
                "European Cup",
            ],
            competition_exclusions: &[
                "fa cup",
                "football association cup",
                "league cup",
                "efl",
                "english football league",
                "football league",
                "championship",
                "league one",
                "league two",
                "league 1",
                "league 2",
                "champions league",
                "europa league",
                "europa conference league",
                "conference league",
                "uefa",
                "european cup",
            ],
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["english premier league", "premier league", "epl"])
        },
    },
    League {
        key: "champions-league",
        game_start: GameStart::Generic,
        name: key("UEFA Champions League"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "uefa.champions", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["uefa champions league"])
        },
    },
    League {
        key: WORLD_CUP,
        game_start: GameStart::Generic,
        name: key("FIFA World Cup"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "fifa.world", false)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["fifa world cup"])
        },
    },
    League {
        key: "ncaab",
        game_start: GameStart::Generic,
        name: key("Men's college basketball"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(EspnLeague {
            scoreboard_group: Some(50),
            scoreboard_limit: 128,
            scoreboard_body_bytes: COLLEGE_BASKETBALL_BODY_BYTES,
            ..espn("basketball", "mens-college-basketball", true)
        }),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            guide_scope: GuideLeagueScope::CollegeBasketball { women: false },
            names: NameDecorations::COLLEGE,
            ..MatchupProfile::compatibility(&[
                "mens college basketball",
                "men s college basketball",
                "ncaa men s basketball",
                "ncaam",
                "ncaab",
            ])
        },
    },
    League {
        key: "ncaawb",
        game_start: GameStart::Generic,
        name: key("Women's college basketball"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(EspnLeague {
            scoreboard_group: Some(50),
            scoreboard_limit: 128,
            scoreboard_body_bytes: COLLEGE_BASKETBALL_BODY_BYTES,
            ..espn("basketball", "womens-college-basketball", true)
        }),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            guide_scope: GuideLeagueScope::CollegeBasketball { women: true },
            names: NameDecorations::COLLEGE,
            ..MatchupProfile::compatibility(&[
                "womens college basketball",
                "women s college basketball",
                "ncaa women s basketball",
                "ncaaw",
                "ncaawb",
            ])
        },
    },
    League {
        key: "europa-league",
        game_start: GameStart::Generic,
        name: key("UEFA Europa League"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "uefa.europa", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["uefa europa league", "europa league"])
        },
    },
    League {
        key: "conference-league",
        game_start: GameStart::Generic,
        name: key("UEFA Conference League"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "uefa.europa.conf", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&[
                "uefa europa conference league",
                "uefa conference league",
                "conference league",
            ])
        },
    },
    League {
        key: "ncaah",
        game_start: GameStart::Generic,
        name: key("Men's college hockey"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("hockey", "mens-college-hockey", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 150,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::COLLEGE_HOCKEY,
            ..MatchupProfile::compatibility(&[
                "mens college hockey",
                "men s college hockey",
                "ncaa hockey",
                "college hockey",
                "ncaah",
            ])
        },
    },
    League {
        key: "championship",
        game_start: GameStart::Generic,
        name: key("EFL Championship"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "eng.2", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&[
                "english league championship",
                "english championship",
                "efl championship",
            ])
        },
    },
    League {
        key: "la-liga",
        game_start: GameStart::Generic,
        name: key("La Liga"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "esp.1", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["spanish la liga", "la liga", "laliga"])
        },
    },
    League {
        key: "ligue-1",
        game_start: GameStart::Generic,
        name: key("Ligue 1"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "fra.1", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["french ligue 1", "ligue 1"])
        },
    },
    League {
        key: "bundesliga",
        game_start: GameStart::Generic,
        name: key("Bundesliga"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "ger.1", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["german bundesliga", "bundesliga"])
        },
    },
    League {
        key: "serie-a",
        game_start: GameStart::Generic,
        name: key("Serie A"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("soccer", "ita.1", true)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            names: NameDecorations::SOCCER,
            ..MatchupProfile::compatibility(&["italian serie a", "serie a"])
        },
    },
    League {
        key: "soccer",
        game_start: GameStart::Generic,
        name: key("Soccer"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: None,
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::TeamMatch,
        matchup: MatchupProfile {
            guide_scope: GuideLeagueScope::Sport("soccer"),
            ..MatchupProfile::compatibility(&["soccer", "association football"])
        },
    },
    League {
        key: "pga",
        game_start: GameStart::Generic,
        name: key("PGA Tour"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("golf", "pga", false)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 240,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::Tournament,
        matchup: MatchupProfile::compatibility(&["pga tour", "pga golf", "pga"]),
    },
    League {
        key: "f1",
        game_start: GameStart::Generic,
        name: key("Formula 1"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("racing", "f1", false)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::Race,
        matchup: MatchupProfile::compatibility(&["formula 1", "formula one", "f1"]),
    },
    League {
        key: "atp",
        game_start: GameStart::Generic,
        name: key("ATP Tour"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("tennis", "atp", false)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::Draw,
        matchup: MatchupProfile::compatibility(&["atp tour", "atp tennis", "atp"]),
    },
    League {
        key: "wta",
        game_start: GameStart::Generic,
        name: key("WTA Tour"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: Some(espn("tennis", "wta", false)),
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::Draw,
        matchup: MatchupProfile::compatibility(&["wta tour", "wta tennis", "wta"]),
    },
    League {
        key: "olympics",
        game_start: GameStart::Generic,
        name: key("Olympics"),
        finished_label: FinishedLabel::Final,
        game_noun: GameNoun::Game,
        roster: None,
        espn: None,
        hub: HubScope::Disabled,
        schedule: Schedule::DEFAULT,
        typical_minutes: 120,
        replay: ReplayProfile::DEFAULT,
        reminders: ReminderPolicy::DEFAULT,
        shape: EventShape::Tournament,
        matchup: MatchupProfile::compatibility(&["olympic games", "olympics"]),
    },
];

/// Finds metadata by its stable Patina league key.
pub fn league(key: &str) -> Option<&'static League> {
    LEAGUES.iter().find(|league| league.key == key)
}

/// Matchup policy, including the compatibility policy for unregistered leagues.
pub fn matchup_for(key: &str) -> &'static MatchupProfile {
    const FALLBACK: MatchupProfile = MatchupProfile::compatibility(&[]);
    league(key).map_or(&FALLBACK, |league| &league.matchup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn league_keys_are_unique_and_lookup_is_exact() {
        for (index, entry) in LEAGUES.iter().enumerate() {
            assert_eq!(league(entry.key), Some(entry), "{} resolves", entry.key);
            assert!(
                LEAGUES[index + 1..]
                    .iter()
                    .all(|later| later.key != entry.key),
                "{} is listed once",
                entry.key
            );
            assert!(!entry.matchup.prefixes.is_empty() && entry.typical_minutes > 0);
        }
        assert_eq!(league("NBA"), None, "keys are case sensitive");
        assert_eq!(league("generated-league"), None);
        assert_eq!(league(""), None);
    }

    #[test]
    fn fixture_wording_defaults_except_for_the_premier_league() {
        let defaults = (FinishedLabel::default(), GameNoun::default());
        assert_eq!(defaults, (FinishedLabel::Final, GameNoun::Game));
        let overrides: Vec<_> = LEAGUES
            .iter()
            .filter_map(|entry| {
                let wording = (entry.finished_label, entry.game_noun);
                (wording != defaults).then_some((entry.key, wording))
            })
            .collect();
        assert_eq!(
            overrides,
            [("premier-league", (FinishedLabel::FullTime, GameNoun::Match))]
        );
    }

    #[test]
    fn each_league_declares_its_start_word() {
        for entry in LEAGUES {
            let expected = match entry.key {
                "nfl" | "premier-league" => GameStart::Kickoff,
                "nba" => GameStart::TipOff,
                _ => GameStart::Generic,
            };
            assert_eq!(entry.game_start, expected, "{}", entry.key);
        }
    }

    #[test]
    fn each_league_preserves_its_club_rows_and_reminder_policies() {
        for key in LEAGUES
            .iter()
            .map(|entry| entry.key)
            .chain(["generated-league"])
        {
            let premier_league = key == "premier-league";
            let schedule = Schedule::for_league(key);
            assert_eq!(schedule.followed_matchday, premier_league, "{key}");
            assert_eq!(schedule.next_fixture_for_idle_club, premier_league, "{key}");
            assert_eq!(schedule.jump_to_next_fixture_day, premier_league, "{key}");
            assert_eq!(
                ReminderPolicy::for_league(key),
                ReminderPolicy {
                    allow_fresh_fixture: premier_league,
                    cancel_when_time_unknown: premier_league,
                    advance_notice: if premier_league {
                        ReminderNotice::PassiveToast
                    } else {
                        ReminderNotice::NativeNotification
                    },
                    offer_watch_at_kickoff: !premier_league,
                    close_club_panel_on_edit: premier_league,
                },
                "{key}",
            );
        }
    }

    #[test]
    fn league_guide_and_score_policies_preserve_each_leagues_defaults() {
        for key in LEAGUES
            .iter()
            .map(|entry| entry.key)
            .chain(["generated-league"])
        {
            let profile = matchup_for(key);
            let premier_league = key == "premier-league";
            let suffixes: &[&str] = if premier_league {
                &["", "football", "soccer"]
            } else {
                &[]
            };
            assert_eq!(profile.guide_candidate_suffixes, suffixes, "{key}");
            assert_eq!(
                profile.allow_named_guide_candidates, premier_league,
                "{key} allow_named_guide_candidates"
            );
            assert_eq!(
                profile.verified_failover, premier_league,
                "{key} verified_failover"
            );
            assert!(
                !profile.anchor_live_guide_at_kickoff,
                "{key} anchor_live_guide_at_kickoff"
            );
            assert_eq!(
                profile.show_match_guide_context, premier_league,
                "{key} show_match_guide_context"
            );
            assert_eq!(
                profile.show_guide_candidate_count, premier_league,
                "{key} show_guide_candidate_count"
            );
            assert_eq!(
                profile.prefer_guide_for_candidates, premier_league,
                "{key} prefer_guide_for_candidates"
            );
            assert_eq!(
                profile.show_guide_listing_start, premier_league,
                "{key} show_guide_listing_start"
            );
            assert_eq!(
                profile.show_named_final_score, premier_league,
                "{key} show_named_final_score"
            );
        }
    }

    #[test]
    fn hub_rollout_and_espn_endpoint_budgets_are_independent() {
        use HubScope::{DefaultOverview, Disabled, OnDemand};

        let expected = [
            ("nba", DefaultOverview, "basketball", "nba", true, None),
            ("nfl", DefaultOverview, "football", "nfl", true, None),
            ("mlb", Disabled, "baseball", "mlb", true, None),
            (
                "ncaaf",
                OnDemand,
                "football",
                "college-football",
                true,
                Some(80),
            ),
            ("nhl", Disabled, "hockey", "nhl", true, None),
            ("premier-league", OnDemand, "soccer", "eng.1", true, None),
            (
                "champions-league",
                Disabled,
                "soccer",
                "uefa.champions",
                true,
                None,
            ),
            (WORLD_CUP, Disabled, "soccer", "fifa.world", false, None),
            (
                "ncaab",
                Disabled,
                "basketball",
                "mens-college-basketball",
                true,
                Some(50),
            ),
            (
                "ncaawb",
                Disabled,
                "basketball",
                "womens-college-basketball",
                true,
                Some(50),
            ),
            (
                "europa-league",
                Disabled,
                "soccer",
                "uefa.europa",
                true,
                None,
            ),
            (
                "conference-league",
                Disabled,
                "soccer",
                "uefa.europa.conf",
                true,
                None,
            ),
            (
                "ncaah",
                Disabled,
                "hockey",
                "mens-college-hockey",
                true,
                None,
            ),
            ("championship", Disabled, "soccer", "eng.2", true, None),
            ("la-liga", Disabled, "soccer", "esp.1", true, None),
            ("ligue-1", Disabled, "soccer", "fra.1", true, None),
            ("bundesliga", Disabled, "soccer", "ger.1", true, None),
            ("serie-a", Disabled, "soccer", "ita.1", true, None),
            ("pga", Disabled, "golf", "pga", false, None),
            ("f1", Disabled, "racing", "f1", false, None),
            ("atp", Disabled, "tennis", "atp", false, None),
            ("wta", Disabled, "tennis", "wta", false, None),
        ];
        for (key, hub, sport, slug, discovery_enabled, scoreboard_group) in expected {
            let entry = league(key).unwrap();
            let (scoreboard_limit, scoreboard_body_bytes) = match key {
                "ncaab" | "ncaawb" => (128, 3 << 20),
                _ => (64, 1 << 20),
            };
            assert_eq!(entry.hub, hub, "{key}");
            assert_eq!(
                entry.espn,
                Some(EspnLeague {
                    sport,
                    league: slug,
                    discovery_enabled,
                    scoreboard_group,
                    scoreboard_limit,
                    scoreboard_body_bytes,
                    teams_limit: 40,
                    cached_scoreboard_days: if matches!(key, "nba" | "nfl") { 20 } else { 12 },
                }),
                "{key}"
            );
        }
        for key in ["soccer", "olympics"] {
            let entry = league(key).unwrap();
            assert_eq!(entry.hub, Disabled, "{key}");
            assert_eq!(entry.espn, None, "{key}");
        }
    }

    #[test]
    fn matchup_defaults_keep_the_shipped_grammar_and_timing() {
        for entry in LEAGUES {
            let grammar = if entry.key == "premier-league" {
                GuideGrammar {
                    subtitle_replay_words: COMPATIBILITY_GRAMMAR.replay_words,
                    ..COMPATIBILITY_GRAMMAR
                }
            } else {
                COMPATIBILITY_GRAMMAR
            };
            assert_eq!(*entry.matchup.grammar, grammar, "{}", entry.key);
            let timing = if entry.key == "premier-league" {
                KickoffTiming {
                    earlier_rounding: None,
                    early_allowance: NonZeroU32::new(60 * 60),
                    ..COMPATIBILITY_TIMING
                }
            } else {
                COMPATIBILITY_TIMING
            };
            assert_eq!(entry.matchup.timing, timing, "{}", entry.key);
            let display = if entry.key == "premier-league" {
                MatchupOrder::HomeFirst
            } else {
                MatchupOrder::AwayFirst
            };
            assert_eq!(entry.matchup.display_order, display, "{}", entry.key);
        }
    }

    #[test]
    fn declared_rosters_validate_their_rows_keys_and_aliases() {
        use std::collections::BTreeSet;

        for league in LEAGUES {
            let Some(roster) = league.roster else {
                continue;
            };
            assert_eq!(league.shape, EventShape::TeamMatch);
            assert_eq!(
                roster.rows().count(),
                roster.entries().count(),
                "{}",
                league.key
            );
            assert_eq!(
                roster.active_entries().count(),
                roster.expected_teams,
                "{}",
                league.key
            );
            let mut keys = BTreeSet::new();
            for entry in roster.entries() {
                assert!(
                    roster.season.is_some()
                        || (entry.first_season.is_none() && entry.last_season.is_none()),
                    "{}: bounded membership needs a roster season",
                    league.key,
                );
                assert!(
                    keys.insert(entry.key),
                    "{}: duplicate key {}",
                    league.key,
                    entry.key
                );
                assert!(
                    entry
                        .key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
                );
                assert_eq!(
                    roster
                        .namespace
                        .id(league.key, &roster.namespace.key(league.key, entry.key)),
                    Some(entry.key)
                );
                let exact: Vec<_> = entry
                    .aliases
                    .split('|')
                    .filter(|alias| !alias.is_empty())
                    .collect();
                assert_eq!(
                    exact.iter().copied().collect::<BTreeSet<_>>().len(),
                    exact.len(),
                    "{}",
                    entry.key
                );
            }
        }
    }

    #[test]
    fn ncaaf_roster_lists_numeric_ids_and_conferences() {
        let roster = league("ncaaf").unwrap().roster.unwrap();
        assert_eq!(roster.season, Some(2026));
        let mut conferences = std::collections::BTreeMap::new();
        for entry in roster.active_entries() {
            assert!(entry.key.parse::<u32>().is_ok_and(|id| id > 0));
            *conferences.entry(entry.group.unwrap()).or_insert(0) += 1;
        }
        assert_eq!(roster.expected_teams, 138);
        assert_eq!(conferences.len(), 11);
        assert_eq!(conferences["Independent"], 2);
    }

    #[test]
    fn only_leagues_with_team_directories_support_exact_team_identity() {
        let exact: Vec<_> = LEAGUES
            .iter()
            .filter(|entry| entry.supports_exact_team_identity())
            .map(|entry| entry.key)
            .collect();
        assert_eq!(
            exact,
            ["nba", "nfl", "mlb", "ncaaf", "nhl", "premier-league"]
        );
        for key in exact {
            let roster = league(key)
                .and_then(|entry| entry.roster)
                .expect("team roster");
            assert_eq!(
                roster.active_entries().count(),
                roster.expected_teams,
                "{key} roster"
            );
        }
        let premier = league("premier-league").expect("premier league");
        assert!(premier.supports_exact_team_identity());
        assert_eq!(premier.shape, EventShape::TeamMatch);
    }

    #[test]
    fn nba_roster_exposes_conference_and_division_for_every_key() {
        let roster = league("nba").unwrap().roster.unwrap();
        for (group, subgroup, keys) in [
            ("Eastern", "Atlantic", "bos bkn nyk phi tor"),
            ("Eastern", "Central", "chi cle det ind mil"),
            ("Eastern", "Southeast", "atl cha mia orl was"),
            ("Western", "Northwest", "den min okc por uta"),
            ("Western", "Pacific", "gsw lac lal phx sac"),
            ("Western", "Southwest", "dal hou mem nop sas"),
        ] {
            for key in keys.split_whitespace() {
                let entry = roster.entries().find(|entry| entry.key == key).unwrap();
                assert_eq!(
                    (entry.group, entry.subgroup),
                    (Some(group), Some(subgroup)),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn season_membership_preserves_historical_keys() {
        let roster = TeamRoster {
            tsv: "111\tGenerated Kites\tGK\t\t\t\t2024\t2025\n\
                  222\tGenerated Owls\tGO\t\tGroup A\t\t2026\t\n\
                  333\tGenerated Robins\tGR\t",
            namespace: TeamKeyNamespace::LocalSlug,
            season: Some(2026),
            expected_teams: 2,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        };
        assert_eq!(
            roster
                .active_entries()
                .map(|row| row.key)
                .collect::<Vec<_>>(),
            ["222", "333"]
        );
        let historical = roster.entries().find(|row| row.key == "111").unwrap();
        assert_eq!(
            roster.entry_for_key("generated", &TeamKey("generated:111".into())),
            Some(historical),
        );
        assert!(historical.in_season(2024) && historical.in_season(2025));
        assert!(!historical.in_season(2023) && !historical.in_season(2026));
        assert!(TeamEntry::parse("444\tGenerated Swifts\tGS\t\t\tSubgroup").is_none());
        assert!(TeamEntry::parse("444\tGenerated Swifts\tGS\t\t\t\t2026\t2025").is_none());
    }

    #[test]
    fn saved_team_keys_share_league_scope_and_require_a_full_provider_namespace() {
        let key = TeamKey::fixture("generated", "football", "generated-league", "abc");
        assert_eq!(key.league(), Some("generated-league"));
        assert_eq!(
            key.fixture_id("generated", "football", "generated-league"),
            Some("abc")
        );
        assert_eq!(
            key.fixture_id("other", "football", "generated-league"),
            None
        );
        assert_eq!(
            key.fixture_id("generated", "soccer", "generated-league"),
            None
        );
        assert_eq!(key.fixture_id("generated", "football", "other"), None);
        for separator in [':', '/'] {
            assert_eq!(
                TeamKey(format!("generated-league{separator}abc")).league(),
                Some("generated-league")
            );
        }
        for malformed in [
            "fixture:generated:football:generated-league",
            "fixture::football:generated-league:abc",
            "",
        ] {
            assert_eq!(TeamKey(malformed.into()).league(), None, "{malformed}");
        }
    }

    #[test]
    fn espn_endpoints_carry_a_scoreboard_group_only_when_declared() {
        assert_eq!(
            Some(espn("hockey", "nhl", false)),
            Some(EspnLeague {
                sport: "hockey",
                league: "nhl",
                discovery_enabled: false,
                scoreboard_group: None,
                scoreboard_limit: 64,
                scoreboard_body_bytes: 1024 * 1024,
                teams_limit: 40,
                cached_scoreboard_days: 12,
            })
        );
        let nfl = league("nfl").and_then(|entry| entry.espn).expect("nfl");
        assert_eq!((nfl.sport, nfl.league), ("football", "nfl"));
        assert!(nfl.discovery_enabled && nfl.scoreboard_group.is_none());
        let college = league("ncaaf").and_then(|entry| entry.espn).expect("ncaaf");
        assert_eq!(college.scoreboard_group, Some(80));
        assert_eq!(league("soccer").and_then(|entry| entry.espn), None);
        for key in ["pga", "f1", "atp", "wta"] {
            let entry = league(key).expect(key);
            assert!(
                !entry.espn.expect(key).discovery_enabled,
                "{key} waits for rollout"
            );
            assert_ne!(entry.shape, EventShape::TeamMatch);
        }
    }
}
