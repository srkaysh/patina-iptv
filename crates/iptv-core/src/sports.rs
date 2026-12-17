//! Sports fixtures and local airing evidence. Hosts own provider requests and playback admission.

pub mod confirmations;
pub mod editions;
mod evidence;
pub mod identity;
pub mod leagues;
pub mod mappings;
pub mod profile;
pub mod reminders;
mod spoilers;

pub use evidence::{
    Access, AiringIdentity, AiringKind, Evidence, FIXTURE_AIRING_TOLERANCE_SECONDS, StationTrust,
    TimingTrust, classify, classify_fixture_airing, classify_fixture_airing_with_timing,
    kickoff_aligned,
};

pub use spoilers::{looks_scored, programme_title_looks_scored};

/// Patina's identity for one fixture, stable across verified corrections.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct EventKey(pub String);

/// Canonical identity for a league, independent of fixture provider.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct LeagueKey(pub String);

/// Canonical identity for a team, independent of the viewer's lineup.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct TeamKey(pub String);

impl TeamKey {
    /// Build the stable fallback identity for a fixture provider's team.
    pub fn fixture(provider: &str, sport: &str, league: &str, id: &str) -> Self {
        let league = leagues::FixtureTeamNamespace::for_scope(provider, sport, league)
            .map_or(league, |namespace| namespace.canonical);
        Self(format!("fixture:{provider}:{sport}:{league}:{id}"))
    }

    /// Use the current provider namespace for a saved college football team.
    pub fn into_canonical(self) -> Self {
        if let Some([provider, sport, league, id]) = self.fixture_scope()
            && let Some(namespace) =
                leagues::FixtureTeamNamespace::for_scope(provider, sport, league)
            && league == namespace.legacy
        {
            return Self::fixture(provider, sport, namespace.canonical, id);
        }
        self
    }

    /// Previous persisted team key used for college football ranks and event hashes.
    pub fn legacy_college_football(&self) -> Option<String> {
        let namespace = leagues::COLLEGE_FOOTBALL_TEAM_NAMESPACE;
        let id = self.fixture_id(namespace.provider, namespace.sport, namespace.legacy)?;
        Some(format!(
            "fixture:{}:{}:{}:{id}",
            namespace.provider, namespace.sport, namespace.legacy
        ))
    }

    /// Canonical league segment, including for legacy slash-separated local keys.
    pub fn league(&self) -> Option<&str> {
        if self.0.starts_with("fixture:") {
            self.fixture_scope()
                .map(|[provider, sport, league, _]| Self::fixture_league(provider, sport, league))
        } else {
            let (league, id) = self.0.split_once([':', '/'])?;
            (!league.is_empty() && !id.is_empty()).then_some(league)
        }
    }

    /// Provider ID only when all scope segments agree.
    pub fn fixture_id(&self, provider: &str, sport: &str, league: &str) -> Option<&str> {
        let [key_provider, key_sport, key_league, id] = self.fixture_scope()?;
        let key_league = Self::fixture_league(key_provider, key_sport, key_league);
        let league = Self::fixture_league(provider, sport, league);
        ((key_provider, key_sport, key_league) == (provider, sport, league)).then_some(id)
    }

    fn fixture_league<'a>(provider: &str, sport: &str, league: &'a str) -> &'a str {
        leagues::FixtureTeamNamespace::for_scope(provider, sport, league)
            .map_or(league, |namespace| namespace.legacy)
    }

    fn fixture_scope(&self) -> Option<[&str; 4]> {
        let mut parts = self.0.strip_prefix("fixture:")?.split(':');
        let scope = [parts.next()?, parts.next()?, parts.next()?, parts.next()?];
        (scope.iter().all(|part| !part.is_empty()) && parts.next().is_none()).then_some(scope)
    }
}

/// Profile-wide visibility and ordering of the Sports browser's leagues and team rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BrowsePreferences {
    /// Explicitly ordered league keys. Newly discovered leagues follow this list.
    pub league_order: Vec<LeagueKey>,
    /// Leagues omitted from the browser.
    pub hidden_leagues: std::collections::BTreeSet<LeagueKey>,
    /// Explicitly ordered team keys. Newly discovered teams follow this list.
    pub team_order: Vec<TeamKey>,
    /// Preferred live feed per team, scoped to a particular playlist incarnation.
    pub team_channels: std::collections::BTreeMap<TeamKey, crate::live::Identity>,
    /// Hidden team identities and their last display names, for restoring them off-season.
    pub hidden_teams: std::collections::BTreeMap<TeamKey, String>,
}

/// A team's display data and its stable canonical key.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Team {
    /// Canonical identity used for grouping, focus and preferences.
    pub key: TeamKey,
    /// Display name from the selected directory or fixture.
    pub name: String,
    /// Text mark used when approved artwork is unavailable.
    pub initials: String,
    /// Short display name supplied by the roster or fixture provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
}

/// A valid, non-empty half-open interval of Unix seconds.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(try_from = "(i64, i64)", into = "(i64, i64)")]
pub struct Interval {
    start: i64,
    end: i64,
}

impl TryFrom<(i64, i64)> for Interval {
    type Error = &'static str;

    fn try_from((start, end): (i64, i64)) -> Result<Self, Self::Error> {
        Self::new(start, end).ok_or("invalid time interval")
    }
}

impl From<Interval> for (i64, i64) {
    fn from(interval: Interval) -> Self {
        (interval.start, interval.end)
    }
}

impl Interval {
    /// Rejects empty, inverted or unrepresentable ranges.
    pub fn new(start: i64, end: i64) -> Option<Self> {
        (end.checked_sub(start)? > 0).then_some(Self { start, end })
    }

    /// First instant in the interval.
    pub fn start(self) -> i64 {
        self.start
    }

    /// First instant past the interval.
    pub fn end(self) -> i64 {
        self.end
    }

    /// Whether this is exactly the window `start..end` in Unix seconds. An archive
    /// window authorizes a replay only when it is the airing itself, to the
    /// second. This is not the guide-minute match
    /// ([`crate::guide::program_is_airing`]), which asks which program the airing
    /// is.
    pub fn spans(self, start: i64, end: i64) -> bool {
        self.start == start && self.end == end
    }

    /// Duration in seconds.
    pub fn duration(self) -> i64 {
        self.end - self.start
    }

    /// Whether the instant is inside the interval.
    pub fn contains(self, now: i64) -> bool {
        self.start <= now && now < self.end
    }

    /// Whether the intervals share any instants.
    pub fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// Normalized coarse game status across sports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EventStatus {
    /// Expected to start as scheduled.
    Scheduled,
    /// In progress.
    Live,
    /// Finished.
    Final,
    /// Moved to a later time or awaiting a replacement schedule.
    Postponed,
    /// Will not take place.
    Canceled,
    /// The source has not supplied a recognized state.
    Unknown,
}

impl EventStatus {
    /// The game will not be played at its listed time: canceled, or
    /// postponed. A called-off game is never a kickoff, never supplies
    /// scores to a listing, and never makes a feed watchable.
    pub fn is_called_off(self) -> bool {
        matches!(self, Self::Canceled | Self::Postponed)
    }

    /// A kickoff reminder can still be set or fire for a game in this
    /// status: not called off, and not finished.
    pub fn offers_reminder(self) -> bool {
        !self.is_called_off() && self != Self::Final
    }
}

/// Discovered sports fixture, regardless of whether a local feed carries it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Event {
    /// Stable fixture identity.
    pub key: EventKey,
    /// Canonical league, or a designated catch-all league for unresolved sports.
    pub league: LeagueKey,
    /// Participating teams in source-independent display order.
    pub participants: Vec<Team>,
    /// Scheduled or nominal grid interval. Unscheduled games have no interval.
    pub interval: Option<Interval>,
    /// Coarse state, independent of scores.
    pub status: EventStatus,
    /// Complete score pair in participant order. Zero is a known score.
    pub scores: Option<[u16; 2]>,
}

impl Event {
    /// Views the published participant order and any available venue metadata.
    pub fn matchup<'a>(&'a self, roles: &'a [VenueRole]) -> Matchup<'a> {
        Matchup { event: self, roles }
    }
}

/// A team's venue assignment, independent of its listing position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VenueRole {
    /// The home team.
    Home,
    /// The away team.
    Away,
    /// The source identifies a neutral venue.
    Neutral,
    /// The source has no reliable venue assignment.
    #[default]
    Unspecified,
}

/// A participant and its result in the matchup's display order.
#[derive(Clone, Copy)]
pub struct MatchupSide<'a> {
    /// The participant's identity and display labels.
    pub team: &'a Team,
    /// The observed venue role.
    pub role: VenueRole,
    /// The participant's score from a complete result, if supplied.
    pub score: Option<u16>,
}

/// An ordered matchup over the compatible event and source role fields.
/// All positional metadata belongs to the team in the same slot.
#[derive(Clone, Copy)]
pub struct Matchup<'a> {
    event: &'a Event,
    roles: &'a [VenueRole],
}

impl<'a> Matchup<'a> {
    /// The teams in display order, also used for team marks and artwork.
    pub fn teams(self) -> &'a [Team] {
        &self.event.participants
    }

    /// The complete score in display order, including zero and equal pairs.
    pub fn scores(self) -> Option<[u16; 2]> {
        self.event.scores
    }

    /// The two team identities, venue roles and scores for a team match.
    pub fn pair(self) -> Option<[MatchupSide<'a>; 2]> {
        let [first, second] = self.teams() else {
            return None;
        };
        let roles = self.roles.try_into().unwrap_or([VenueRole::Unspecified; 2]);
        Some([0, 1].map(|index| MatchupSide {
            team: [first, second][index],
            role: roles[index],
            score: self.scores().map(|scores| scores[index]),
        }))
    }

    /// Whether the source establishes both venue roles in the displayed pair.
    pub fn venue_order(self) -> Option<profile::MatchupOrder> {
        venue_order(self.pair()?.map(|side| side.role))
    }

    /// Both sides in league display order, retaining published order when roles are unknown.
    pub fn display_pair(self) -> Option<[MatchupSide<'a>; 2]> {
        let mut pair = self.pair()?;
        let preferred = leagues::matchup_for(&self.event.league.0).display_order;
        if venue_order(pair.map(|side| side.role)).is_some_and(|order| order != preferred) {
            pair.swap(0, 1);
        }
        Some(pair)
    }

    /// Whether a provider pair needs to switch slots for the league's display order.
    /// The canonical keys break ties when the source supplies no usable venue order.
    pub fn reverse_for_display(
        preferred: profile::MatchupOrder,
        teams: [&TeamKey; 2],
        roles: [VenueRole; 2],
    ) -> bool {
        venue_order(roles).map_or(teams[0] > teams[1], |order| order != preferred)
    }
}

fn venue_order(roles: [VenueRole; 2]) -> Option<profile::MatchupOrder> {
    use profile::MatchupOrder;
    match roles {
        [VenueRole::Home, VenueRole::Away] => Some(MatchupOrder::HomeFirst),
        [VenueRole::Away, VenueRole::Home] => Some(MatchupOrder::AwayFirst),
        _ => None,
    }
}

/// Provider-local event identity, including sport and league namespaces.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct FixtureRef {
    /// Configured provider identity.
    pub provider: String,
    /// Sport identifier within the provider's catalog.
    pub sport: String,
    /// League identifier within the sport.
    pub league: String,
    /// Provider competition or event ID.
    pub event: String,
}

/// Scheduled broadcaster information that may help locate a local airing.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BroadcastOffer {
    /// Network or service brand.
    pub network: String,
    /// Specific local affiliate or feed edition, when supplied.
    pub affiliate: Option<String>,
    /// Language of the feed, when known.
    pub language: Option<String>,
    /// Market of the offer, when supplied.
    pub region: Option<String>,
}

/// Strength of the current evidence and access decision for a local option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchStatus {
    /// Verified airing on a permitted channel.
    Confirmed,
    /// A candidate that requires explicit manual selection or stronger evidence.
    Possible,
    /// Previously observed evidence that can no longer verify playback.
    Stale,
    /// Local policy or a conflicting/dismissed airing excludes the option.
    Restricted,
}

/// Evidence for an individual fixture and local airing. A host revalidates
/// this value before handing over playback or promoting an active preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchOption {
    /// Exact event covered by this decision.
    pub event: EventKey,
    /// Source, source incarnation and channel identity.
    pub channel: crate::live::Identity,
    /// Exact local guide or verified slot interval.
    pub airing: Interval,
    /// Opaque revision of the source and airing evidence.
    pub revision: String,
    /// Display name of the local channel.
    pub name: String,
    /// Latest local classification of the option.
    pub status: WatchStatus,
}

impl WatchOption {
    /// Whether this evidence confirms the selected event at the instant of live playback.
    pub fn confirms_live(&self, event: &EventKey, now: i64) -> bool {
        self.status == WatchStatus::Confirmed && &self.event == event && self.airing.contains(now)
    }
}

#[cfg(test)]
mod status_tests {
    use super::EventStatus::{self, *};

    /// The two status sets every copy used to spell on its own (logic plan
    /// wave 2): called off = Canceled, Postponed; reminder offered = neither
    /// of those and not Final. Pure table: no clock, wait or shared state.
    #[test]
    fn called_off_and_reminder_sets_cover_every_status() {
        let table: [(EventStatus, bool, bool); 6] = [
            (Scheduled, false, true),
            (Live, false, true),
            (Unknown, false, true),
            (Final, false, false),
            (Postponed, true, false),
            (Canceled, true, false),
        ];
        for (status, called_off, reminder) in table {
            assert_eq!(status.is_called_off(), called_off, "{status:?}: called off");
            assert_eq!(status.offers_reminder(), reminder, "{status:?}: reminder");
        }
    }
}
