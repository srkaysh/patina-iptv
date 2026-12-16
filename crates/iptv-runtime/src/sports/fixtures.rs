//! Optional fixture metadata, independent of lineup, transport and playback authority.
mod artwork;
mod cache;
#[cfg(feature = "native")]
pub(super) mod espn;
#[cfg(any(feature = "native", test, feature = "test-support"))]
mod scoreboard;
#[cfg(all(test, feature = "native"))]
mod tests;

#[cfg(any(test, feature = "test-support"))]
pub use super::fixture_links::FixtureLinkApproval;
#[cfg(all(test, feature = "native"))]
pub(super) use artwork::assert_retained_logo_cache_reuse;
pub use artwork::{
    ArtworkCache, ArtworkPolicy, ArtworkProbe, ArtworkVisibility, RestoredLogo, TeamLogo,
    VettedArtwork,
};
pub(super) use artwork::{ArtworkRegistry, TeamLogoObservation, TeamLogoSource};
pub(crate) use cache::Cache;
#[cfg(test)]
pub(super) use scoreboard::parse_scoreboard_for;
#[cfg(any(test, feature = "test-support"))]
pub use scoreboard::{ProviderTeam, ScoreboardMock, parse_scoreboard, parse_teams};

#[cfg(test)]
pub(super) fn parse_provider_test_scoreboard(
    bytes: &[u8],
    window: &FixtureWindow,
) -> Result<FixtureBatch, FixtureError> {
    scoreboard::parse_scoreboard_for(bytes, window, "espn", true)
}

use super::SportsFollows;
use crate::Runtime;
use crate::network::NetFuture;
use iptv_core::sports::leagues::{HubScope, Schedule, league};
use iptv_core::sports::{BroadcastOffer, Event, FixtureRef, Interval, LeagueKey, TeamKey};
use iptv_import::CancelToken;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const MAX_RECORDS: usize = 512;
const MAX_LEAGUES: usize = 18;
pub(super) fn espn_league(key: &str) -> Option<&'static iptv_core::sports::leagues::League> {
    league(key).filter(|league| league.espn.is_some_and(|espn| espn.discovery_enabled))
}

#[cfg(feature = "native")]
fn espn_discovery_league(key: &str) -> Option<&'static iptv_core::sports::leagues::League> {
    espn_league(key).filter(|_| super::league_enabled(key))
}

#[cfg(any(feature = "native", test, feature = "test-support"))]
const MAX_BODY: usize = iptv_core::sports::leagues::EspnLeague::STANDARD_BODY_BYTES;

/// The exact UTC range and canonical league to request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FixtureWindow {
    league: LeagueKey,
    interval: Interval,
}

impl FixtureWindow {
    /// Bounds both the date request and cache key.
    pub fn new(league: LeagueKey, interval: Interval) -> Option<Self> {
        let valid = !league.0.is_empty()
            && league.0.len() <= 64
            && league
                .0
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._".contains(&byte));
        (valid && interval.duration() <= Schedule::MAX_QUERY_SECONDS)
            .then_some(Self { league, interval })
    }

    /// The league whose independently normalized fixtures are requested.
    pub fn league(&self) -> &LeagueKey {
        &self.league
    }

    /// The UTC window for discovery and completeness.
    pub fn interval(&self) -> Interval {
        self.interval
    }
}

/// Discovery scope for the currently visible Sports group.
pub enum FixtureScope<'a> {
    /// Warm opted-in schedules for saved teams at startup.
    Startup(&'a SportsFollows),
    /// Browse a single selected league.
    League(&'a LeagueKey),
    /// Browse Today or Favorites, with an optional focused score request.
    Overview {
        /// Focused league when the viewer has enabled scores.
        score_league: Option<&'a LeagueKey>,
        /// The profile's enabled league and team follows.
        follows: &'a SportsFollows,
    },
    /// Keep leagues from the playing game or its open panel fresh.
    WithVideo {
        /// Scope of the visible group, or the overview over video.
        browse: &'a FixtureScope<'a>,
        /// Leagues required by playback or its panel.
        leagues: &'a BTreeSet<LeagueKey>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FixturePriority {
    Requested,
    Followed,
    DefaultOverview,
}

impl FixtureScope<'_> {
    fn priority(&self, key: &LeagueKey) -> Option<FixturePriority> {
        use FixturePriority::*;
        let team_follows = |follows: &SportsFollows| {
            follows
                .teams
                .iter()
                .any(|team| team.league() == Some(key.0.as_str()))
        };
        match self {
            Self::Startup(follows) => team_follows(follows).then_some(Followed),
            Self::League(selected) => (*selected == key).then_some(Requested),
            Self::WithVideo { browse, leagues } => {
                if leagues.contains(key) {
                    Some(Requested)
                } else {
                    browse.priority(key)
                }
            }
            Self::Overview {
                score_league,
                follows,
            } => {
                if *score_league == Some(key) {
                    Some(Requested)
                } else if follows.leagues.contains(key) || team_follows(follows) {
                    Some(Followed)
                } else {
                    league(&key.0)
                        .is_some_and(|entry| entry.hub == HubScope::DefaultOverview)
                        .then_some(DefaultOverview)
                }
            }
        }
    }
}

/// The host's effective preference for the installed metadata source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixtureConsent {
    /// Fetching through the configured source is enabled.
    OptedIn,
    /// The source must not fetch and cached observations must be cleared.
    Disabled,
}

/// What this response can establish about the selected window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FixtureCoverage {
    /// No approved provider for the window and owner.
    #[default]
    Unsupported,
    /// Approved provider present, with no usable response yet.
    Unknown,
    /// A response establishes individual records, with incomplete scope.
    Partial,
    /// Retained observations, too old or degraded to establish absence.
    Stale,
    /// Positive coverage of the entire requested window, including an empty slate.
    Complete,
}

pub use iptv_core::sports::VenueRole as Role;

/// A discovered logo reference. The host needs independent rights and transport policy to use it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct LogoCandidate {
    /// Identity of the team with this suggested mark.
    pub team: TeamKey,
    /// HTTPS metadata reference, subject to artwork policy.
    pub href: String,
    /// Dark or light rendering preference supplied by the metadata.
    pub variant: Option<String>,
}

/// One source-scoped observation. No lineup or credentials enter these records.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FixtureRecord {
    /// Upstream identity within a provider, sport and league.
    pub identity: FixtureRef,
    /// Portable fixture for display, with a stable Patina key.
    pub event: Event,
    /// Bounded provider-supplied names in participant order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matchup_names: Vec<Vec<String>>,
    /// Provider-supplied abbreviations in participant order, for structured titles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matchup_abbreviations: Vec<Vec<String>>,
    /// Display label for a draw, race, tournament, or other non-team observation.
    pub event_label: Option<String>,
    /// Roles aligned with `event.participants`.
    pub roles: Vec<Role>,
    /// Source season, when the data supplies one.
    pub season: Option<String>,
    /// Source edition, when explicitly supplied.
    pub edition: Option<String>,
    /// Broadcaster hints that never grant direct Watch.
    pub broadcasts: Vec<BroadcastOffer>,
    /// Artwork metadata that has passed syntax checks only.
    pub logos: Vec<LogoCandidate>,
    /// Candidates from the team directory, after scoreboard candidates.
    pub directory_logos: Vec<LogoCandidate>,
    /// Known finish time of a final, independently of its scheduled interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
}

impl FixtureRecord {
    pub(super) fn matchup(&self) -> iptv_core::sports::Matchup<'_> {
        self.event.matchup(&self.roles)
    }
}

/// Normalized provider output for one requested window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureBatch {
    /// Validated observations within the requested scope.
    pub records: Vec<FixtureRecord>,
    /// Positive complete coverage, or partial individual observations.
    pub coverage: FixtureCoverage,
}

/// Readable cached fixtures, including state and last observation time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FixtureSnapshot {
    /// Bounded normalized source records.
    pub records: Vec<FixtureRecord>,
    /// Coverage for this exact range.
    pub coverage: FixtureCoverage,
    /// Exact request interval when fresh coverage has a trusted completeness witness.
    pub covered_interval: Option<Interval>,
    /// Unix seconds of the most recent valid response.
    pub observed_at: Option<i64>,
}

/// Exact coverage is always owned by one league window.
#[derive(Default)]
pub(super) struct Observations {
    pub records: Vec<FixtureRecord>,
    pub coverage: BTreeMap<LeagueKey, FixtureCoverage>,
    pub complete_windows: BTreeMap<LeagueKey, Interval>,
    // Owner-validated proof can outlast display freshness, and a partial response
    // does not renew retained rows.
    pub fresh_authority: Option<BTreeSet<FixtureRef>>,
    // A partial response can retain a record without renewing its artwork.
    pub retained_artwork: BTreeSet<FixtureRef>,
}

impl Observations {
    pub(super) fn collect(windows: impl IntoIterator<Item = (LeagueKey, FixtureSnapshot)>) -> Self {
        let mut observations = Self::default();
        for (league, snapshot) in windows {
            if let Some(interval) = snapshot
                .covered_interval
                .filter(|_| snapshot.coverage == FixtureCoverage::Complete)
            {
                observations
                    .complete_windows
                    .insert(league.clone(), interval);
            }
            observations.coverage.insert(league, snapshot.coverage);
            observations.records.extend(snapshot.records);
        }
        observations
    }

    pub(super) fn summary(&self) -> FixtureCoverage {
        use FixtureCoverage::*;
        let mut states = self.coverage.values().copied().peekable();
        if states.peek().is_none() || states.clone().all(|state| state == Unsupported) {
            Unsupported
        } else if states.clone().all(|state| state == Complete) {
            Complete
        } else if states
            .clone()
            .any(|state| matches!(state, Complete | Partial))
        {
            Partial
        } else if states.any(|state| state == Stale) {
            Stale
        } else {
            Unknown
        }
    }

    pub(super) fn fresh_records(&self) -> impl Iterator<Item = &FixtureRecord> {
        self.records.iter().filter(|record| {
            self.fresh_authority.as_ref().map_or_else(
                || {
                    matches!(
                        self.coverage.get(&record.event.league),
                        Some(FixtureCoverage::Complete | FixtureCoverage::Partial)
                    )
                },
                |set| set.contains(&record.identity),
            )
        })
    }
}

/// Failure categories without source credentials, response bodies or addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixtureError {
    /// Provider or owner capability is unavailable.
    Unsupported,
    /// The visible/background owner or initiating operation retired.
    Canceled,
    /// Shared provider budget is exhausted.
    Busy,
    /// The provider advised waiting before another request.
    RateLimited(Duration),
    /// Request timed out or failed before a usable response.
    Transport,
    /// The response could not be normalized.
    InvalidResponse,
    /// The response exceeded its byte, pagination or record budget.
    LimitExceeded,
}

impl std::fmt::Display for FixtureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => formatter.write_str("fixture source unavailable"),
            Self::Canceled => formatter.write_str("fixture request canceled"),
            Self::Busy => formatter.write_str("fixture requests at capacity"),
            Self::RateLimited(_) => formatter.write_str("fixture source rate limited"),
            Self::Transport => formatter.write_str("fixture request failed"),
            Self::InvalidResponse => formatter.write_str("invalid fixture response"),
            Self::LimitExceeded => formatter.write_str("fixture response exceeded its budget"),
        }
    }
}

impl std::error::Error for FixtureError {}

/// A replaceable source of normalized public schedules. No method receives IPTV data.
pub trait FixtureProvider: Send + Sync {
    /// League windows this owner may discover from the configured source.
    fn leagues(&self) -> Vec<LeagueKey>;

    /// Whether the source currently supports requests for this league.
    fn supports(&self, _league: &LeagueKey) -> bool {
        true
    }

    /// Purges optional provider observations when the viewer disables the source.
    fn clear_observations(&self) {}

    /// How long one request may run before the cache gives up on it. A test
    /// provider that holds a request until the test releases it overrides
    /// this, because the test's own waits are not bounded by the cache.
    fn request_deadline(&self) -> std::time::Duration {
        cache::DEADLINE
    }

    /// Fetches bounded schedule data for the specified sport/league and UTC window.
    fn fixtures(
        &self,
        window: FixtureWindow,
        cancel: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>>;
}

/// Deterministic, replaceable fixture source for development and tests.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct SyntheticProvider {
    leagues: BTreeSet<LeagueKey>,
    records: Vec<FixtureRecord>,
    coverage: FixtureCoverage,
}

#[cfg(any(test, feature = "test-support"))]
impl SyntheticProvider {
    /// Creates an in-memory source of generated sports fixtures.
    pub fn new(records: Vec<FixtureRecord>, coverage: FixtureCoverage) -> Self {
        let leagues = records
            .iter()
            .map(|record| record.event.league.clone())
            .collect();
        Self {
            leagues,
            records,
            coverage,
        }
    }

    /// Declares leagues that also have coverage when there are no fixture records.
    pub fn with_leagues(mut self, leagues: impl IntoIterator<Item = LeagueKey>) -> Self {
        self.leagues.extend(leagues);
        self
    }
}

#[cfg(any(test, feature = "test-support"))]
impl FixtureProvider for SyntheticProvider {
    fn leagues(&self) -> Vec<LeagueKey> {
        self.leagues.iter().cloned().collect()
    }

    fn fixtures(
        &self,
        window: FixtureWindow,
        cancel: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(async move {
            if cancel.is_canceled() {
                return Err(FixtureError::Canceled);
            }
            Ok(FixtureBatch {
                records: self
                    .records
                    .iter()
                    .filter(|record| relevant(record, &window))
                    .take(MAX_RECORDS + 1)
                    .cloned()
                    .collect(),
                coverage: self.coverage,
            })
        })
    }
}

fn relevant(record: &FixtureRecord, window: &FixtureWindow) -> bool {
    record.event.league == window.league
        && record
            .event
            .interval
            .is_none_or(|interval| window.interval.overlaps(interval))
}

impl Runtime {
    /// Installs the native ESPN metadata source if none is configured.
    /// The existing fixture consent controls whether it can make requests.
    pub fn configure_espn_sports(&self) -> bool {
        #[cfg(feature = "native")]
        {
            let fixtures = &self.sports_state().fixtures;
            if fixtures.supported() {
                return true;
            }
            // The native shell configures its source before the owner starts
            // accepting work. Consent and the service epoch still gate I/O.
            espn::Espn::new(self.network().as_ref(), self.services()).is_ok_and(|provider| {
                fixtures.install(std::sync::Arc::new(provider));
                true
            })
        }
        #[cfg(not(feature = "native"))]
        false
    }

    /// Reports whether this runtime has an approved fixture adapter installed.
    pub fn sports_fixture_provider_supported(&self) -> bool {
        self.services().is_current() && self.sports_state().fixtures.supported()
    }

    /// Whether access to an available fixture source is enabled.
    pub fn sports_fixtures_enabled(&self) -> bool {
        self.services().is_current() && self.sports_state().fixtures.enabled()
    }

    /// Updates this owner's fixture preference. Disabling purges its cache.
    pub fn set_sports_fixture_consent(&self, consent: FixtureConsent) {
        if self.services().is_current() {
            let enabled = self.sports_state().fixtures.enabled();
            self.sports_state()
                .fixtures
                .consent(consent, &self.services());
            self.sports_state()
                .artwork
                .consent(consent, &self.services());
            if enabled && consent == FixtureConsent::Disabled {
                self.sports_state().reminders.retire();
            }
        }
    }

    /// Returns cached sports metadata, without making a network request.
    pub fn cached_sports_fixtures(&self, window: &FixtureWindow, now: i64) -> FixtureSnapshot {
        if self.services().is_current() {
            self.sports_state().fixtures.get(window, now)
        } else {
            FixtureSnapshot::default()
        }
    }

    /// Available league windows for the installed adapter, independent of consent.
    pub fn sports_fixture_windows(&self, interval: Interval) -> Vec<FixtureWindow> {
        if self.services().is_current() {
            self.sports_state().fixtures.windows(interval)
        } else {
            Vec::new()
        }
    }

    /// Bounded discovery windows in requested, followed and default overview order.
    pub fn sports_fixture_windows_for(
        &self,
        interval: Interval,
        scope: FixtureScope<'_>,
    ) -> Vec<FixtureWindow> {
        if self.services().is_current() {
            self.sports_state()
                .fixtures
                .request_windows(interval, scope)
        } else {
            Vec::new()
        }
    }

    /// Restores retained public fixture data before a Sports query.
    pub async fn restore_sports_fixtures(&self, windows: &[FixtureWindow], now: i64) {
        #[cfg(feature = "native")]
        self.sports_state()
            .fixtures
            .restore(windows, now, &self.services())
            .await;
        #[cfg(not(feature = "native"))]
        let _ = (windows, now);
    }

    /// Lets still-fresh observations bridge the next scheduled refresh.
    /// The browse owner calls this before awaiting the guide or fixture reads.
    pub fn preserve_sports_fixture_handoff(&self, windows: &[FixtureWindow], now: i64) {
        if self.services().is_current() {
            self.sports_state().fixtures.preserve_handoff(windows, now);
        }
    }

    /// Refreshes this exact fixture window through its owner-approved configured source.
    /// Concurrent calls for the same window share one fetch.
    pub fn refresh_sports_fixtures(
        &self,
        window: FixtureWindow,
        now: i64,
    ) -> impl std::future::Future<Output = Result<FixtureSnapshot, FixtureError>> + use<> {
        self.sports_state()
            .fixtures
            .refresh(window, now, self.services())
    }

    /// Drop pending refreshes when Sports is no longer visible or the host backgrounds.
    pub fn set_sports_fixtures_visible(&self, visible: bool) {
        self.sports_state().fixtures.visible(visible);
    }

    /// Saves explicit reviewed mappings for a generated source.
    #[cfg(any(test, feature = "test-support"))]
    pub fn replace_synthetic_sports_links(
        &self,
        approvals: Vec<FixtureLinkApproval>,
    ) -> impl std::future::Future<Output = Result<(), crate::Error>> + use<> {
        let services = self.services();
        let supported = self.sports_fixtures_enabled();
        if supported {
            self.sports_state().reminders.retire();
        }
        async move {
            if !supported {
                return Err(crate::Error::unavailable(
                    "fixture approval requires an opted-in development source",
                ));
            }
            let rows: Vec<_> = approvals.into_iter().map(|approval| approval.row).collect();
            Ok(services
                .call(move |store| store.replace_sports_fixture_approvals(&rows))
                .await?)
        }
    }

    /// Installs a generated fixture source for explicitly opted-in development scenarios.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_synthetic_sports_provider(
        &self,
        provider: Option<std::sync::Arc<dyn FixtureProvider>>,
    ) {
        self.sports_state().reminders.retire();
        self.sports_state().fixtures.replace(provider);
    }
}
