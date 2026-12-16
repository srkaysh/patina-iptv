//! Owner-bound Sports discovery and playback evidence over the published IPTV guide.
#![warn(missing_docs)]

pub mod backtest;
#[cfg(feature = "native")]
pub mod coverage;
mod directory;
mod evidence;
pub(crate) mod fence;
mod fixture_links;
pub mod fixtures;
mod local;
mod mappings;
use iptv_core::sports::mappings::Binding;
use mappings::FeedPlan;
#[cfg(test)]
mod matching_corpus_tests;
pub(crate) mod reminders;
mod retrieval;

use crate::inspection::{
    ChannelRef, InspectionControl, InspectionError, InspectionResult, Query, SourceScope,
    SportsDismissal, SportsPreference, TimeWindow, authorized_query, recheck_sports_airing,
};
use crate::{Error, Runtime};
use fixture_links::broadcasters;
use iptv_core::guide::{Schedule, unix_of};
use iptv_core::sports::leagues::{HubScope, league, matchup_for};
use iptv_core::sports::profile::KickoffTiming;
use iptv_core::sports::{
    Event, EventKey, Interval, LeagueKey, TeamKey, VenueRole, WatchOption, WatchStatus,
    identity::EventLinks,
};
use iptv_library::SourceId;
use iptv_search::ChannelId;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

pub use directory::{listed_teams, participant_roster_names, roster_team_key, schedule_team_key};
pub use evidence::FixtureEvidence;
pub use local::guide_cups::GuideCupAiring;
pub use reminders::{Kickoff, ReminderNotice, ReminderTime, SavedReminderTap};

/// Whether the league participates in the current Sports Hub rollout.
pub fn league_enabled(key: &str) -> bool {
    league(key).is_some_and(|entry| entry.hub != HubScope::Disabled)
}

/// Whether a saved team can participate in the current Sports Hub rollout.
pub fn team_enabled(key: &TeamKey) -> bool {
    // Saved keys without a known league stay available for profile management.
    key.league()
        .is_none_or(|key| iptv_core::sports::leagues::league(key).is_none() || league_enabled(key))
}

/// The catalog owner's Sports fixtures, exact-airing decisions and reminder timers.
#[derive(Default)]
pub(super) struct State {
    fixtures: fixtures::Cache,
    artwork: fixtures::ArtworkRegistry,
    dismissals: fence::State,
    reminders: reminders::State,
    confirmations: std::cell::RefCell<iptv_core::sports::confirmations::Confirmations>,
}

impl State {
    pub(super) fn quiesce(&self) {
        self.fixtures.visible(false);
        self.reminders.retire();
    }
}

/// Whether eligible local-channel listings establish coverage in the viewed interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GuideCoverage {
    /// No complete authority for this window, including partial coverage or no guide.
    #[default]
    Unknown,
    /// The guide retained evidence past its freshness window or through an input failure.
    Stale,
    /// A fresh, coherent set of usable listings spans each eligible channel's window.
    Complete,
}

/// Durable league and team follows for the profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SportsFollows {
    /// Canonical leagues the viewer follows.
    pub leagues: BTreeSet<LeagueKey>,
    /// Canonical teams the viewer follows.
    pub teams: BTreeSet<TeamKey>,
}

impl From<Vec<SportsPreference>> for SportsFollows {
    fn from(preferences: Vec<SportsPreference>) -> Self {
        let mut follows = Self::default();
        for preference in preferences {
            match preference {
                SportsPreference::League(key) => {
                    if league_enabled(&key) {
                        follows.leagues.insert(LeagueKey(key));
                    }
                }
                SportsPreference::Team(key) => {
                    let team = TeamKey(key).into_canonical();
                    if team_enabled(&team) {
                        follows.teams.insert(team);
                    }
                }
            }
        }
        follows
    }
}

/// One profile preference keyed by locally canonical sports identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SportsFollow {
    /// Follow a league.
    League(LeagueKey),
    /// Follow a team.
    Team(TeamKey),
}

/// The desired follow state for a league or team.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowState {
    /// Add this identity to Following.
    Following,
    /// Remove this identity from Following.
    Unfollowed,
}

/// A channel eligible for team preferences in this authorized lineup read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamFeed {
    /// Durable, playlist-scoped identity. This never authorizes playback.
    pub channel: iptv_core::live::Identity,
    /// Current display name.
    pub name: String,
    /// Playlist name for disambiguating channels.
    pub source: String,
    /// Unambiguous original team label or league-qualified guide ID.
    pub team: Option<TeamKey>,
}

/// Discovery, matching and preferences from one accepted owner query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SportsSnapshot {
    /// Event identities shared by group rows, Search and event details.
    pub events: Vec<Event>,
    /// Available choices for team channel preferences.
    pub team_feeds: Vec<TeamFeed>,
    /// Explicit assignments for guide channels in this lineup.
    pub feed_rules: HashMap<iptv_core::live::Identity, Vec<Binding>>,
    ambiguous_feeds: BTreeSet<TeamKey>,
    /// Candidate airings scoped to source, incarnation, event and evidence.
    pub options: Vec<SportsOption>,
    /// Local guide coverage for the queried window.
    pub coverage: GuideCoverage,
    /// Independent fixture coverage for this exact window.
    pub fixture_coverage: fixtures::FixtureCoverage,
    /// Current authorized redirects from original fixture and airing identities.
    pub links: EventLinks,
    /// Profile follows at the time of this snapshot.
    pub follows: SportsFollows,
    plays: std::collections::BTreeMap<ChannelRef, u32>,
    sports_listings: Vec<SportsGuideListing>,
    search: HashMap<iptv_core::sports::EventKey, Vec<String>>,
    window: Option<Interval>,
    guide_read_error: Option<InspectionError>,
    fixture_events: BTreeSet<EventKey>,
    fresh_fixture_events: BTreeSet<EventKey>,
    fixture_completions: BTreeMap<EventKey, i64>,
    suppressed_fixtures: Vec<Event>,
    reminder_fixtures: BTreeMap<EventKey, (Interval, iptv_core::sports::EventStatus)>,
    complete_fixture_windows: BTreeMap<LeagueKey, Interval>,
    broadcast_networks: HashMap<EventKey, Vec<String>>,
    fixture_event_labels: HashMap<EventKey, String>,
    venue_roles: HashMap<EventKey, [VenueRole; 2]>,
    fixture_approvals: Vec<iptv_library::inspection::SportsFixtureApproval>,
    reminder_projections: Vec<(EventKey, EventKey)>,
    team_logos: HashMap<TeamKey, Vec<fixtures::TeamLogo>>,
    guide_cups: BTreeMap<TeamKey, Vec<GuideCupAiring>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SportsGuideListing {
    channel: iptv_core::live::Identity,
    name: String,
    airing: Interval,
    revision: String,
    sports: [Option<&'static str>; 2],
}

impl SportsGuideListing {
    fn from_airing(airing: &iptv_library::inspection::SportsAiring) -> Option<Self> {
        let sports = directory::listing_sports(&airing.title, &airing.category);
        if sports == [None, None] && !directory::is_sports_listing(&airing.title, &airing.category)
        {
            return None;
        }
        Some(Self {
            channel: iptv_core::live::Identity {
                source: airing.channel.source.0,
                incarnation: airing.source_incarnation.clone(),
                channel: airing.channel.content.to_string(),
            },
            name: airing.channel_name.clone(),
            airing: Interval::new(airing.from, airing.to)?,
            revision: airing.revision.clone(),
            sports,
        })
    }
}

/// A sports listing and whether the guide names the game's sport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SportsGuideOption {
    /// The unverified listing offered through the ordinary guide.
    pub option: WatchOption,
    /// Whether its title or category identifies the game's sport.
    pub same_sport: bool,
}

impl SportsSnapshot {
    /// A snapshot whose Search finds `event` by `words`, without building the
    /// directory the runtime derives them from.
    #[cfg(feature = "test-support")]
    pub fn with_searchable_event(mut self, event: Event, words: Vec<String>) -> Self {
        self.search.insert(event.key.clone(), words);
        self.events.push(event);
        self
    }

    /// Unique team feeds in the eligible lineup. Multiple editions require a viewer choice.
    pub fn detected_team_channels(&self) -> BTreeMap<TeamKey, iptv_core::live::Identity> {
        let mut unique = BTreeMap::new();
        for feed in &self.team_feeds {
            if let Some(team) = &feed.team
                && !self.ambiguous_feeds.contains(team)
            {
                unique
                    .entry(team.clone())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(&feed.channel));
            }
        }
        unique
            .into_iter()
            .filter_map(|(team, feed)| Some((team, feed?.clone())))
            .collect()
    }

    /// Returns the best known completion time of a displayed fixture.
    pub fn fixture_completion(&self, event: &EventKey) -> Option<i64> {
        self.fixture_completions.get(event).copied()
    }

    /// First-run cup listings from the guide for a followed club.
    pub fn guide_cup_airings(&self, team: &TeamKey) -> &[GuideCupAiring] {
        self.guide_cups.get(team).map_or(&[], Vec::as_slice)
    }

    /// Plays from the same saved history used by Recently watched.
    pub fn channel_plays(&self, channel: &iptv_core::live::Identity) -> u32 {
        self.plays
            .get(&ChannelRef {
                source: SourceId(channel.source),
                content: iptv_providers::ContentId::from_stored(&channel.channel),
            })
            .copied()
            .unwrap_or_default()
    }

    /// Sports listings in the requested interval of the accepted guide read.
    pub fn sports_guide_options(&self, event: &Event, window: Interval) -> Vec<SportsGuideOption> {
        let sport = league(&event.league.0)
            .and_then(|league| league.espn.map(|espn| espn.sport))
            .or_else(|| (event.league.0 == "soccer").then_some("soccer"));
        self.sports_listings
            .iter()
            .filter(|listing| listing.airing.overlaps(window))
            .map(|listing| SportsGuideOption {
                option: WatchOption {
                    revision: listing.revision.clone(),
                    event: event.key.clone(),
                    channel: listing.channel.clone(),
                    name: listing.name.clone(),
                    airing: listing.airing,
                    status: WatchStatus::Possible,
                },
                same_sport: sport.is_some() && listing.sports.contains(&sport),
            })
            .collect()
    }

    /// Canonical event keys backed by fresh positive fixture observations.
    pub fn fresh_fixture_event_keys(&self) -> &BTreeSet<EventKey> {
        &self.fresh_fixture_events
    }

    /// Canonical event keys with an observed fixture record in the accepted window.
    pub fn fixture_event_keys(&self) -> &BTreeSet<EventKey> {
        &self.fixture_events
    }

    /// Fixture observations hidden by a schedule conflict. Their participants
    /// still have a scheduled game for purposes of absence certification.
    pub fn suppressed_fixtures(&self) -> &[Event] {
        &self.suppressed_fixtures
    }

    /// Exact intervals with complete, current fixture coverage, by league.
    pub fn complete_fixture_windows(&self) -> &BTreeMap<LeagueKey, Interval> {
        &self.complete_fixture_windows
    }

    /// Networks announced for a fresh fixture. These do not authorize playback.
    pub fn broadcast_networks(&self, event: &EventKey) -> &[String] {
        let key = self.links.projected(event).unwrap_or(event);
        self.broadcast_networks.get(key).map_or(&[], Vec::as_slice)
    }

    /// A provider's bounded display title for a non-team event.
    pub fn fixture_event_label(&self, event: &EventKey) -> Option<&str> {
        let key = self.links.projected(event).unwrap_or(event);
        self.fixture_event_labels.get(key).map(String::as_str)
    }

    /// Venue roles aligned with the event's displayed teams, when recorded.
    pub fn venue_roles(&self, event: &EventKey) -> &[VenueRole] {
        let key = self.links.canonical(event).unwrap_or(event);
        self.venue_roles
            .get(key)
            .map_or(&[], |roles| roles.as_slice())
    }

    /// Whether the local guide read failed while independent fixtures remained available.
    pub fn guide_read_failed(&self) -> bool {
        self.guide_read_error.is_some()
    }

    /// Logo candidates for a displayed team. Scoreboard candidates precede
    /// directory fallbacks, with variants suited to the supplied background.
    pub fn team_logos<'a>(
        &'a self,
        team: &TeamKey,
        dark_background: bool,
    ) -> impl Iterator<Item = &'a fixtures::TeamLogo> + use<'a> {
        let logos = self.team_logos.get(team).map_or(&[][..], Vec::as_slice);
        let current_assets: HashSet<_> = logos
            .iter()
            .filter(|logo| logo.has_current_metadata() && logo.priority(dark_background).is_some())
            .map(fixtures::TeamLogo::cache_identity)
            .collect();
        let mut seen = HashSet::new();
        (0..4)
            .flat_map(move |priority| {
                logos
                    .iter()
                    .filter(move |logo| logo.priority(dark_background) == Some(priority))
            })
            .filter(move |logo| {
                let asset = logo.cache_identity();
                // The same asset can be observed in more than one fixture. A
                // cache-only copy must not shadow one that can fill the cache.
                (logo.has_current_metadata() || !current_assets.contains(&asset))
                    && seen.insert(asset)
            })
    }

    /// Finds canonical participant and league terms without matching score or guide detail strings.
    pub fn search(&self, text: &str) -> Vec<&Event> {
        let query = iptv_search::Query::parse(text);
        if query.is_empty() {
            return Vec::new();
        }
        self.events
            .iter()
            .filter(|event| {
                self.search
                    .get(&event.key)
                    .is_some_and(|words| query.match_tokens(words).is_some())
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FixtureProof {
    identity: iptv_core::sports::FixtureRef,
    event: EventKey,
    kickoff: Interval,
    teams: [TeamKey; 2],
    names: retrieval::NameEvidence,
    direct: bool,
    guide_event: Option<EventKey>,
    candidate: Option<GuideCandidateReason>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalProof {
    dismissal: SportsDismissal,
    prior_dismissal: Option<SportsDismissal>,
    prior_matchup: Option<EventKey>,
    title: String,
    sub_title: Option<String>,
    category: String,
    description: Option<String>,
    station: String,
    window: Interval,
    airing: Interval,
    event: Event,
    fixture: Option<FixtureProof>,
    fresh_until: Option<i64>,
    initially_confirmed: bool,
    listing_hidden: bool,
    overlap_trimmed: bool,
}

impl LocalProof {
    fn dismissals(&self) -> impl Iterator<Item = &SportsDismissal> {
        std::iter::once(&self.dismissal).chain(&self.prior_dismissal)
    }
}

/// Why this guide listing can be offered for manual inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideCandidateReason {
    /// The listing names the competition and starts at the fixture's kickoff.
    LeagueOnly,
    /// The programme starts before the league's allowed lead-in.
    StartsTooEarly,
    /// The listing names the matchup but lacks enough evidence for verification.
    UnverifiedAiring,
}

/// A live Sports option's current guide cell. Recording still requires approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingOccurrence {
    /// Channel index in the displayed schedule.
    pub row: usize,
    /// First guide minute of the displayed program.
    pub program_start: i32,
    /// Current minute on the same schedule.
    pub now_minute: i32,
}

/// A source-specific local option with its original evidence envelope.
#[derive(Clone, PartialEq, Eq)]
pub struct SportsOption {
    /// Current classification for display. Admission checks the sealed authority independently.
    pub option: WatchOption,
    source_name: String,
    canonical: Option<EventKey>,
    proof: Option<LocalProof>,
}

impl std::fmt::Debug for SportsOption {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct(stringify!(SportsOption))
            .field("option", &self.option)
            .field("candidate", &self.guide_candidate_reason())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "test-support")]
impl SportsOption {
    /// A choice without evidence, for tests that never reach admission.
    pub fn without_evidence(option: WatchOption) -> Self {
        Self {
            option,
            source_name: String::new(),
            canonical: None,
            proof: None,
        }
    }
}

impl SportsOption {
    /// Whether the choice has scoped local evidence that can be dismissed.
    pub fn can_dismiss(&self) -> bool {
        self.proof.is_some()
    }

    /// The lineup carrying the proposed airing.
    pub fn source_name(&self) -> &str {
        &self.source_name
    }

    /// The guide listing's own title for the airing, when local guide
    /// data proposed it.
    pub fn listing_title(&self) -> Option<&str> {
        self.proof
            .as_ref()
            .filter(|proof| !proof.listing_hidden)
            .map(|proof| proof.title.as_str())
            .filter(|title| !title.is_empty())
    }

    /// The reason for offering an unverified guide listing on a scheduled fixture.
    pub fn guide_candidate_reason(&self) -> Option<GuideCandidateReason> {
        self.proof.as_ref()?.fixture.as_ref()?.candidate
    }

    /// Whether the guide cut this listing short where the next listing starts.
    pub fn listing_overlaps(&self) -> bool {
        self.proof
            .as_ref()
            .is_some_and(|proof| proof.overlap_trimmed)
    }

    /// Scheduled fixture kickoff, or the locally identified game's start.
    pub fn kickoff(&self) -> Option<i64> {
        let proof = self.proof().ok()?;
        proof
            .fixture
            .as_ref()
            .map(|fixture| fixture.kickoff)
            .or(proof.event.interval)
            .map(Interval::start)
    }

    fn is_archive_candidate(&self) -> bool {
        self.option.status == WatchStatus::Possible
            && self.proof().is_ok_and(|proof| {
                proof.event.status == iptv_core::sports::EventStatus::Final
                    && self.guide_candidate_reason().is_some()
            })
    }

    /// Offset within the selected programme, or zero when kickoff is outside it.
    pub fn replay_offset(&self, now: i64) -> i32 {
        let Ok(proof) = self.proof() else {
            return 0;
        };
        if !iptv_core::sports::leagues::ReplayProfile::for_league(&proof.event.league.0)
            .from_fixture_start
        {
            return 0;
        }
        self.kickoff()
            .filter(|&kickoff| kickoff <= now && proof.airing.contains(kickoff))
            .and_then(|kickoff| kickoff.checked_sub(proof.airing.start()))
            .and_then(|offset| i32::try_from(offset).ok())
            .unwrap_or_default()
    }

    fn display_under(&mut self, event: &EventKey) {
        self.canonical = Some(event.clone());
        self.option.event = event.clone();
    }

    fn proof(&self) -> InspectionResult<&LocalProof> {
        let proof = self.proof.as_ref().ok_or(InspectionError::StaleEvidence)?;
        if self.option.event.0.as_str()
            != self
                .canonical
                .as_ref()
                .map_or(proof.dismissal.event.as_str(), |key| key.0.as_str())
            || self.option.channel.source != proof.dismissal.channel.source.0
            || self.option.channel.incarnation != proof.dismissal.source_incarnation
            || self.option.channel.channel != proof.dismissal.channel.content.as_str()
            || self.option.revision != proof.dismissal.revision
            || self.option.airing != proof.airing
        {
            return Err(InspectionError::StaleEvidence);
        }
        Ok(proof)
    }
}

/// A successful evidence recheck for the accepting publication and runtime owner.
/// Ordinary playback still needs its atomic PIN and capacity admission.
#[derive(Clone)]
pub struct SportsAdmission {
    choice: SportsOption,
    owner: std::sync::Weak<crate::store_service::Service>,
    owner_epoch: u64,
    schedule: std::rc::Weak<dyn Schedule>,
    publication: u64,
    guide_edit: u64,
    import: crate::library::ImportRevision,
    dismissals: Vec<fence::Admission>,
}

impl std::fmt::Debug for SportsAdmission {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SportsAdmission")
            .field("event", &self.choice.option.event)
            .field("publication", &self.publication)
            .finish_non_exhaustive()
    }
}

impl SportsAdmission {
    /// The verified choice with its latest display status.
    pub fn option(&self) -> &WatchOption {
        &self.choice.option
    }
}

// Fixture evidence and reporting use the same league policy.
fn league_timing(key: &str) -> KickoffTiming {
    matchup_for(key).timing
}

fn observe_fixtures(cache: &fixtures::Cache, window: Interval, now: i64) -> fixtures::Observations {
    let mut fresh = BTreeSet::new();
    let mut retained_artwork = BTreeSet::new();
    let mut observed =
        fixtures::Observations::collect(cache.windows(window).into_iter().map(|scope| {
            cache.visit_fresh(&scope, now, |record| {
                fresh.insert(record.identity.clone());
            });
            cache.visit_omitted(&scope, |identity| {
                retained_artwork.insert(identity.clone());
            });
            let snapshot = cache.get(&scope, now);
            (scope.league().clone(), snapshot)
        }));
    observed.fresh_authority = Some(fresh);
    observed.retained_artwork = retained_artwork;
    observed
}

fn fixture_current(proof: &LocalProof, retrieval: &retrieval::Retrieval<'_>) -> bool {
    let matching = retrieval.find_listing(
        &proof.title,
        proof.sub_title.as_deref(),
        &proof.category,
        &proof.station,
        proof.description.as_deref(),
        proof.airing,
    );
    if let Some(fixture) = &proof.fixture
        && fixture.names == retrieval::NameEvidence::LeagueOnly
    {
        return matches!(matching, retrieval::Match::Unknown)
            && retrieval
                .league_only_games(
                    &proof.title,
                    proof.sub_title.as_deref(),
                    &proof.category,
                    proof.description.as_deref(),
                    proof.airing.start(),
                )
                .into_iter()
                .any(|record| {
                    record.identity == fixture.identity
                        && record.event.key == fixture.event
                        && record.event.interval == Some(fixture.kickoff)
                });
    }
    match (&proof.fixture, matching) {
        (None, retrieval::Match::Unknown) => true,
        (None, retrieval::Match::Unique(record, retrieval::NameEvidence::Title)) => {
            // A choice originally authorized by the guide alone remains
            // valid only if fresh fixture evidence agrees with that choice.
            record.event.league == proof.event.league
                && fixture_links::automatic::same_pair(&proof.event, record)
                && record.event.interval.is_some_and(|kickoff| {
                    retrieval.timing(&record.event.league.0).aligns_airing(
                        kickoff.start(),
                        proof.airing.start(),
                        Some(proof.airing),
                    ) && kickoff.overlaps(proof.airing)
                })
        }
        (Some(fixture), retrieval::Match::Unique(record, names)) => {
            fixture.names == names
                && record.identity == fixture.identity
                && record.event.key == fixture.event
                && record.event.interval == Some(fixture.kickoff)
                && record.matchup().pair().is_some_and(|[first, second]| {
                    let saved = fixture.teams.each_ref();
                    let current = [&first.team.key, &second.team.key];
                    current == saved || [current[1], current[0]] == saved
                })
        }
        _ => false,
    }
}

fn recheck_fixture(cache: &fixtures::Cache, proof: &LocalProof, now: i64) -> bool {
    let mut nearby = Vec::new();
    for window in cache.windows(proof.window) {
        cache.visit_fresh(&window, now, |record| {
            if fixture_recheck_candidate(record, proof) {
                nearby.push(record.clone());
            }
        });
    }
    fixture_current(proof, &retrieval::Retrieval::new(&nearby))
}

fn fixture_recheck_candidate(record: &fixtures::FixtureRecord, proof: &LocalProof) -> bool {
    record.event.interval.is_some_and(|interval| {
        // Descriptions can name several matches across the available slate.
        // Keep those competitors on refresh even when kickoff is too far to tune.
        record.event.league == proof.event.league
            && (proof
                .fixture
                .as_ref()
                .is_some_and(|fixture| fixture.names == retrieval::NameEvidence::ScopedDescription)
                || proof.fixture.is_none()
                    && fixture_links::automatic::same_pair(&proof.event, record))
            || retrieval::near_start(
                league_timing(&record.event.league.0),
                interval.start(),
                proof.airing.start(),
            )
    })
}

fn source_query() -> Query {
    Query {
        scope: SourceScope::AllEnabled,
        text: String::new(),
        include_hidden: false,
        limit: iptv_library::inspection::MAX_PAGE,
        cursor: None,
    }
}

fn project_guide<E>(
    evidence: crate::inspection::SportsEvidence,
    window: Interval,
    now: i64,
    retrieval: &retrieval::Retrieval<'_>,
    broadcasts: Vec<broadcasters::Game>,
    plan: &FeedPlan,
    dismissed: impl FnMut(&SportsDismissal) -> Result<bool, E>,
) -> Result<(SportsSnapshot, Vec<broadcasters::Suggestions>), E> {
    let (mut snapshot, channels, paused_choices) =
        local::project_with_fixtures(evidence, window, now, retrieval, league_enabled, dismissed)?;
    for row in &channels {
        if let Some(rules) = plan.channels.get(&row.key) {
            snapshot.feed_rules.insert(
                iptv_core::live::Identity {
                    source: row.key.source.0,
                    incarnation: row.source_incarnation.clone(),
                    channel: row.key.content.to_string(),
                },
                rules.clone(),
            );
        }
    }
    let hints = broadcasters::collect_with_feeds(
        broadcasts,
        window,
        &channels,
        snapshot.options.iter().chain(&paused_choices),
        &plan.preferred,
        &plan.channels,
        &mut snapshot.team_feeds,
    );
    Ok((snapshot, hints))
}

fn finish_snapshot(
    snapshot: &mut SportsSnapshot,
    observed: fixtures::Observations,
    hints: Vec<broadcasters::Suggestions>,
    now: i64,
) {
    let retrieval = retrieval::Retrieval::new(observed.fresh_records());
    snapshot.options.retain(|choice| {
        choice.proof.as_ref().is_none_or(|proof| {
            (proof.fixture.is_none() && !proof.initially_confirmed)
                || fixture_current(proof, &retrieval)
        })
    });
    let broadcast_hints = broadcasters::current(hints, &observed, now);
    fixture_links::project(snapshot, observed, now);
    fixture_links::finish_guide_candidates(snapshot, now);
    broadcasters::attach(snapshot, broadcast_hints);
    snapshot.events.sort_by(|a, b| {
        (a.interval.is_none(), a.interval, &a.key).cmp(&(b.interval.is_none(), b.interval, &b.key))
    });
}

impl Runtime {
    /// Queries enabled sources without changing the shown lineup or opening a connection.
    pub fn query_sports(
        &self,
        window: Interval,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<SportsSnapshot>> + use<> {
        let authorization = self.parental_snapshot();
        let ledger_authorization = authorization.clone();
        let include_fixtures = self.sports_fixtures_enabled();
        let ledger_control = control.clone();
        let budget = control.timeout.min(crate::inspection::QUERY_DEADLINE);
        let started = crate::time::Instant::now();
        let deadline = started + budget;
        let fixtures = self.sports_state().fixtures.clone();
        let initial = observe_fixtures(&fixtures, window, now);
        let broadcasts = broadcasters::games(&initial, now);
        let guide = authorized_query(
            self,
            control,
            authorization,
            move |store| {
                // Allow for queue time and reserve half the remaining budget for
                // projection, authorization and any approval writes.
                let scanning = crate::time::Instant::now();
                let scan_until = scanning + deadline.saturating_duration_since(scanning) / 2;
                let metadata_until = scanning + deadline.saturating_duration_since(scanning) / 4;
                let partial_lineup = std::cell::Cell::new(false);
                let truncated = std::cell::Cell::new(false);
                let retrieval = retrieval::Retrieval::new(initial.fresh_records());
                // Many guide rows repeat a title and category across time slots.
                let last_listing = RefCell::new(None::<(String, String, bool)>);
                let preferred = store.sports_browse_preferences()?.team_channels;
                let rules = store.sports_mappings()?;
                let index = mappings::Index::new(&rules);
                let mut channels = BTreeMap::new();
                let priority_ids: HashSet<_> = preferred
                    .values()
                    .map(|id| (id.source, id.incarnation.as_str(), id.channel.as_str()))
                    .collect();
                let active = broadcasters::active_targets(&broadcasts);
                let mut priority = broadcasters::scan_priority(&broadcasts);
                // Unread editions can make a match ambiguous. Scanned rows go
                // through the normal replay and event-slot filters below.
                let mut unread = BTreeMap::new();
                let (evidence, supplemental) = match store.sports_evidence_by_priority(
                    &source_query(),
                    iptv_library::inspection::TimeWindow {
                        from: window.start(),
                        to: window.end(),
                    },
                    now,
                    None,
                    (
                        |listing| retrieval.wants_description(listing),
                        |title, subtitle, category, description, start| {
                            retrieval.retains_listing(title, subtitle, category, description, start)
                        },
                        |title, category| {
                            let mut last = last_listing.borrow_mut();
                            if let Some((prior_title, prior_category, known_sport)) = last.as_ref()
                                && title == prior_title
                                && category == prior_category
                            {
                                return *known_sport;
                            }
                            let known_sport =
                                directory::listing_sports(title, category) != [None, None];
                            *last = Some((title.to_owned(), category.to_owned(), known_sport));
                            known_sport
                        },
                    ),
                    (
                        |key, incarnation, groups, group, station, epg_id| {
                            let bindings = index.resolve(key, incarnation, groups);
                            if let Some(team) =
                                broadcasters::mapped_team_hint(group, station, epg_id, &bindings)
                            {
                                *unread.entry(team).or_insert(0usize) += 1;
                            }
                            let manual = mappings::scan_rank(&bindings, &active);
                            if !bindings.is_empty() {
                                channels.insert(key.clone(), bindings);
                            }
                            if priority_ids.contains(&(
                                key.source.0,
                                incarnation,
                                key.content.as_str(),
                            )) {
                                0
                            } else {
                                manual.unwrap_or_else(|| priority(group, station, epg_id) + 5)
                            }
                        },
                        || {
                            let elapsed = crate::time::Instant::now() >= metadata_until;
                            partial_lineup.set(elapsed);
                            !elapsed
                        },
                        || {
                            let elapsed = crate::time::Instant::now() >= scan_until;
                            truncated.set(elapsed);
                            !elapsed
                        },
                    ),
                )? {
                    Ok(read) => read,
                    Err(error) => return Ok(Err(error)),
                };
                if (partial_lineup.get() || truncated.get()) && evidence.channels.is_empty() {
                    return Ok(Err(InspectionError::Deadline));
                }
                for row in &evidence.channels {
                    if let Some(team) = broadcasters::mapped_team_hint(
                        row.group_name.as_deref(),
                        row.station_name.as_deref(),
                        row.epg_id.as_deref(),
                        channels.get(&row.key).map_or(&[][..], Vec::as_slice),
                    ) && let Some(count) = unread.get_mut(&team)
                    {
                        *count = count.saturating_sub(1);
                    }
                }
                let sports_listings = evidence
                    .airings
                    .iter()
                    .chain(&supplemental)
                    .filter_map(SportsGuideListing::from_airing)
                    .collect::<Vec<_>>();
                let (mut snapshot, hints) = project_guide(
                    evidence,
                    window,
                    now,
                    &retrieval,
                    broadcasts,
                    &FeedPlan {
                        preferred,
                        channels,
                    },
                    |dismissal| store.sports_dismissed(dismissal),
                )?;

                snapshot.ambiguous_feeds = unread
                    .into_iter()
                    .filter_map(|(team, count)| (count > 0).then_some(team))
                    .collect();
                if partial_lineup.get() {
                    // Unseen metadata makes uniqueness impossible to establish.
                    snapshot.ambiguous_feeds.extend(
                        snapshot
                            .team_feeds
                            .iter()
                            .filter_map(|feed| feed.team.clone()),
                    );
                }
                snapshot.sports_listings = sports_listings;
                let matching_channels = snapshot
                    .options
                    .iter()
                    .chain(
                        hints
                            .iter()
                            .flat_map(|group| &group.options)
                            .map(|option| &option.choice),
                    )
                    .map(|choice| &choice.option.channel);
                for channel in matching_channels.chain(
                    snapshot
                        .sports_listings
                        .iter()
                        .map(|listing| &listing.channel),
                ) {
                    let key = ChannelRef {
                        source: SourceId(channel.source),
                        content: iptv_providers::ContentId::from_stored(&channel.channel),
                    };
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        snapshot.plays.entry(key)
                    {
                        let key = entry.key();
                        let count = store.live_play_count(key.source, &key.content)?;
                        entry.insert(count);
                    }
                }
                if include_fixtures {
                    snapshot.fixture_approvals = store.sports_fixture_approvals()?;
                }
                snapshot.reminder_projections = store.sports_reminder_projections()?;
                Ok(Ok((snapshot, hints)))
            },
            |(snapshot, hints)| {
                let mut channels: Vec<ChannelRef> = snapshot
                    .options
                    .iter()
                    .chain(
                        hints
                            .iter()
                            .flat_map(|group| &group.options)
                            .map(|option| &option.choice),
                    )
                    .map(|choice| &choice.option.channel)
                    .chain(
                        snapshot
                            .guide_cups
                            .values()
                            .flatten()
                            .map(|cup| &cup.channel),
                    )
                    .map(|channel| ChannelRef {
                        source: SourceId(channel.source),
                        content: iptv_providers::ContentId::from_stored(&channel.channel),
                    })
                    .collect();
                channels.extend(snapshot.sports_listings.iter().map(|listing| ChannelRef {
                    source: SourceId(listing.channel.source),
                    content: iptv_providers::ContentId::from_stored(&listing.channel.channel),
                }));
                channels.extend(snapshot.team_feeds.iter().map(|feed| ChannelRef {
                    source: SourceId(feed.channel.source),
                    content: iptv_providers::ContentId::from_stored(&feed.channel.channel),
                }));
                channels.sort();
                channels.dedup();
                channels
            },
        );
        let services = self.services();
        async move {
            let guide = guide.await;
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            let mut observed = observe_fixtures(&fixtures, window, now);
            let (mut snapshot, hints) = match guide {
                Ok(value) => value,
                Err(
                    error @ (InspectionError::Storage
                    | InspectionError::Deadline
                    | InspectionError::Busy),
                ) if observed.summary() != fixtures::FixtureCoverage::Unsupported => {
                    // Public fixtures can still be shown without any local airing proof.
                    (
                        SportsSnapshot {
                            guide_read_error: Some(error),
                            ..SportsSnapshot::default()
                        },
                        Vec::new(),
                    )
                }
                Err(error) => return Err(error),
            };
            snapshot.window = Some(window);
            let approvals = fixture_links::pending_automatic_approvals(&snapshot, &observed, now);
            if !approvals.is_empty() && crate::time::Instant::now() < deadline {
                let canceled = ledger_control.cancel.clone();
                let persisted = services.call(move |store| {
                    if canceled.is_canceled() {
                        return Ok(Vec::new());
                    }
                    store.upsert_automatic_sports_fixture_approvals(&approvals)?;
                    store.sports_fixture_approvals()
                });
                match crate::inspection::guarded(&services, &ledger_control, deadline, async {
                    persisted.await.map_err(|_| InspectionError::Storage)
                })
                .await
                {
                    Ok(saved) => snapshot.fixture_approvals = saved,
                    Err(error @ (InspectionError::Canceled | InspectionError::OwnerClosed)) => {
                        return Err(error);
                    }
                    Err(_) => {}
                }
                // Consent or observations can change during the owner write.
                observed = observe_fixtures(&fixtures, window, now);
                if !ledger_authorization.policy_current()
                    || ledger_authorization
                        .epoch
                        .load(std::sync::atomic::Ordering::SeqCst)
                        != ledger_authorization.at
                {
                    return Err(InspectionError::PermissionDenied);
                }
            }
            finish_snapshot(&mut snapshot, observed, hints, now);
            Ok(snapshot)
        }
    }

    /// Reads the saved Sports group and team layout.
    pub async fn sports_browse_preferences(
        &self,
    ) -> Result<iptv_core::sports::BrowsePreferences, Error> {
        Ok(self
            .services()
            .call(|store| store.sports_browse_preferences())
            .await?)
    }

    /// Persists the Sports group and team layout on the writer lane.
    pub async fn save_sports_browse_preferences(
        &self,
        preferences: iptv_core::sports::BrowsePreferences,
    ) -> Result<(), Error> {
        Ok(self
            .services()
            .call(move |store| store.save_sports_browse_preferences(&preferences))
            .await?)
    }

    /// Reads saved Sports follows independently of the guide and fixture window.
    pub fn list_sports_follows(
        &self,
    ) -> impl Future<Output = Result<SportsFollows, Error>> + use<> {
        let read = self.services().call(|store| store.sports_follows());
        async move { Ok(read.await?.into()) }
    }

    /// Saves one follow in the profile store and returns the updated preferences.
    pub fn set_sports_follow(
        &self,
        follow: SportsFollow,
        state: FollowState,
    ) -> impl Future<Output = Result<SportsFollows, Error>> + use<> {
        let follow = match follow {
            SportsFollow::League(league) => SportsPreference::League(league.0),
            SportsFollow::Team(team) => SportsPreference::Team(team.0),
        };
        let save = self
            .services()
            .call(move |store| store.set_sports_follow(&follow, state == FollowState::Following));
        async move { Ok(save.await?.into()) }
    }

    /// Records the viewer's answer that `event` plays on `channel` ("Yes,
    /// keep watching"): for this game only, on this installation, until
    /// `until` (the game's end, with room for overtime). It is no evidence
    /// for admission or for any other game or channel. Returns whether it
    /// changed anything.
    pub fn confirm_sports_channel(
        &self,
        event: EventKey,
        channel: iptv_core::live::Identity,
        until: i64,
    ) -> bool {
        self.sports_state()
            .confirmations
            .borrow_mut()
            .confirm(event, channel, until)
    }

    /// Takes back the viewer's answer for `event` on `channel` (the undo).
    /// Returns whether there was one.
    pub fn unconfirm_sports_channel(
        &self,
        event: &EventKey,
        channel: &iptv_core::live::Identity,
    ) -> bool {
        self.sports_state()
            .confirmations
            .borrow_mut()
            .unconfirm(event, channel)
    }

    /// Whether the viewer confirmed `event` on `channel` and the answer has
    /// not lapsed at `now`.
    pub fn sports_channel_confirmed(
        &self,
        event: &EventKey,
        channel: &iptv_core::live::Identity,
        now: i64,
    ) -> bool {
        self.sports_state()
            .confirmations
            .borrow()
            .is_confirmed(event, channel, now)
    }

    /// The channels the viewer confirmed for `event`, current at `now`.
    pub fn sports_confirmed_channels(
        &self,
        event: &EventKey,
        now: i64,
    ) -> Vec<iptv_core::live::Identity> {
        let mut confirmations = self.sports_state().confirmations.borrow_mut();
        confirmations.prune(now);
        confirmations.channels(event, now)
    }

    /// Forgets every answer for `event`, once its fixture is final.
    pub fn forget_sports_confirmations(&self, event: &EventKey) -> bool {
        self.sports_state()
            .confirmations
            .borrow_mut()
            .clear_event(event)
    }

    /// Dismisses a particular mapped airing without changing the station's global guide assignment.
    pub fn dismiss_sports_option(
        &self,
        choice: &SportsOption,
    ) -> impl Future<Output = InspectionResult<()>> + use<> {
        let services = self.services();
        let queued = choice.proof().and_then(|proof| {
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            // Prefer the guide's exact airing identity when the fixture
            // projection supplied a different event key.
            let dismissal = proof
                .prior_dismissal
                .as_ref()
                .unwrap_or(&proof.dismissal)
                .clone();
            let write = self.sports_state().dismissals.begin_write(&dismissal);
            Ok(services.call(move |store| {
                let _write = write;
                store.dismiss_sports_airing(&dismissal)
            }))
        });
        async move {
            let outcome = queued?.await;
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            if !outcome.map_err(|_| InspectionError::Storage)? {
                return Err(InspectionError::StaleEvidence);
            }
            Ok(())
        }
    }

    /// Whether the chosen source and channel are represented in the current schedule.
    /// Availability here does not grant viewing access or prove an airing.
    pub fn sports_option_in_current_schedule(&self, choice: &SportsOption) -> bool {
        self.sports_option_current_row(choice).is_some()
    }

    /// Current schedule row for an affordance, without affirming its airing.
    pub fn sports_option_current_row(&self, choice: &SportsOption) -> Option<usize> {
        self.sports_schedule_row(&*self.schedule(), choice).ok()
    }

    /// Locate the live option in one schedule snapshot. Read elapsed display
    /// time only for a resolved row, since the first read may start that clock.
    /// The recording target and Sports admission retain the exact airing.
    pub fn sports_recording_occurrence(
        &self,
        choice: &SportsOption,
        wall_unix: i64,
        shown_secs: impl FnOnce() -> u64,
    ) -> Option<RecordingOccurrence> {
        let option = &choice.option;
        if !option.confirms_live(&option.event, wall_unix) {
            return None;
        }
        let schedule = self.schedule();
        let row = self.sports_schedule_row(&*schedule, choice).ok()?;
        let now_minute = iptv_core::guide::now_minute(&*schedule, wall_unix, shown_secs());
        let program_start = schedule.program_at(row, now_minute).start;
        // The guide rounds a listing's start down to the minute.
        let start = unix_of(&*schedule, program_start);
        (start..start + 60)
            .contains(&option.airing.start())
            .then_some(RecordingOccurrence {
                row,
                program_start,
                now_minute,
            })
    }

    /// Capture the original listing before waiting for Sports or parental approval.
    /// The caller still needs a current Sports admission before submitting this target.
    pub fn sports_recording_target(
        &self,
        choice: &SportsOption,
    ) -> Option<iptv_core::recording::AiringTarget> {
        use iptv_core::recording::{AiringListing, AiringTarget, Request};

        let proof = choice.proof().ok()?;
        let schedule = self.schedule();
        let row = self.sports_schedule_row(&*schedule, choice).ok()?;
        let channel = &choice.option.channel;
        Some(AiringTarget {
            original: Request {
                source: channel.source,
                channel: channel.channel.clone(),
                channel_name: schedule.channel_name(row),
                title: iptv_epg::fold_superscripts(&proof.title).into_owned(),
                start: proof.airing.start(),
                end: proof.airing.end(),
            },
            incarnation: channel.incarnation.clone(),
            listing: AiringListing::Exact {
                title: proof.title.clone(),
                sub_title: proof.sub_title.clone(),
            },
        })
    }

    /// Whether the published Sports evidence verifies the listing displayed on this row now.
    pub fn sports_has_verified_live_listing(
        &self,
        snapshot: &SportsSnapshot,
        row: usize,
        minute: i32,
        now: i64,
    ) -> bool {
        let schedule = self.schedule();
        // The guide displays the listing at the last second of each minute.
        let displayed_at = unix_of(&*schedule, minute) + 59;
        snapshot.options.iter().any(|choice| {
            choice.option.confirms_live(&choice.option.event, now)
                && choice.proof().is_ok_and(|proof| {
                    proof.initially_confirmed
                        && proof.airing.contains(displayed_at)
                        && proof.fresh_until.is_some_and(|until| now < until)
                        && self.sports_schedule_row(&*schedule, choice) == Ok(row)
                        && Self::sports_exact_listing(&*schedule, row, proof)
                })
        })
    }

    fn sports_schedule_row(
        &self,
        schedule: &dyn Schedule,
        choice: &SportsOption,
    ) -> InspectionResult<usize> {
        let row = self
            .sports_guide_channel(&choice.option, schedule)
            .ok_or(InspectionError::ChannelMissing)?;
        if schedule.channel_hidden(row)
            || schedule.channel_block(row) != iptv_core::organization::Block::None
        {
            return Err(InspectionError::PermissionDenied);
        }
        Ok(row)
    }

    /// Resolves a guide candidate without supplying evidence of the matchup.
    pub fn sports_guide_channel(
        &self,
        option: &WatchOption,
        schedule: &dyn Schedule,
    ) -> Option<usize> {
        let combined = schedule
            .as_any()
            .is_some_and(|value| value.is::<iptv_guide::combined::CombinedSchedule>());
        if combined != self.catalog.combined() {
            return None;
        }
        let channel = &option.channel;
        let identity = ChannelId::in_source(channel.source, &channel.incarnation, &channel.channel);
        self.resolve_search_channel(&identity, schedule)
    }

    /// Checks the original exact option on the analysis lane, without switching playlists
    /// or consuming a parental grant. Use it again after delayed or interactive admission.
    /// Whether to play live or from the archive is checked at final row admission.
    pub fn revalidate_sports(
        &self,
        choice: SportsOption,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<SportsAdmission>> + use<> {
        self.revalidate_sports_option(choice, now, control, false)
    }

    /// Rechecks a verified or explicitly selected unverified archive occurrence.
    pub fn revalidate_sports_archive(
        &self,
        choice: SportsOption,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<SportsAdmission>> + use<> {
        self.revalidate_sports_option(choice, now, control, true)
    }

    fn revalidate_sports_option(
        &self,
        choice: SportsOption,
        now: i64,
        control: InspectionControl,
        archive: bool,
    ) -> impl Future<Output = InspectionResult<SportsAdmission>> + use<> {
        let candidate_archive = archive && choice.is_archive_candidate();
        let services = self.services();
        let source = SourceId(choice.option.channel.source);
        let active = self.schedule();
        let row = self.sports_schedule_row(&*active, &choice);
        let owner = Arc::downgrade(&self.store);
        let publication = self.catalog.schedule_revision();
        let guide_edit = crate::stored::guide_edit_revision(self, source);
        let import = crate::library::import_revision(self, source);
        let request = choice.proof().and_then(|proof| {
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            row?;
            if !(candidate_archive
                || proof.initially_confirmed && choice.option.status == WatchStatus::Confirmed)
            {
                return Err(InspectionError::StaleEvidence);
            }
            let dismissals = &self.sports_state().dismissals;
            let fences = proof
                .dismissals()
                .map(|dismissal| dismissals.admit(dismissal))
                .collect::<Option<Vec<_>>>()
                .ok_or(InspectionError::StaleEvidence)?;
            Ok((proof.clone(), fences))
        });
        let fixtures = self.sports_state().fixtures.clone();
        let pending = request.map(|(proof, fences)| {
            let window = TimeWindow {
                from: proof.airing.start(),
                to: proof.airing.end(),
            };
            let description_at = proof
                .fixture
                .as_ref()
                .filter(|fixture| fixture.names.uses_description())
                .map(|_| window.from);
            let read = recheck_sports_airing(
                self,
                control,
                (proof.dismissal.clone(), proof.prior_dismissal.clone()),
                window,
                now,
                description_at,
                move |evidence, dismissed| {
                    let timing = league_timing(&proof.event.league.0);
                    local::recheck(evidence, &proof, now, dismissed, timing, candidate_archive)
                },
            );
            (read, fences)
        });
        async move {
            let (read, dismissals) = pending?;
            #[cfg(feature = "test-support")]
            crate::boundary_delay::wait_for_hold("sports_verification", "revalidate").await;
            let fresh_until = read.await?;
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            if !dismissals.iter().all(fence::Admission::current)
                || choice
                    .proof
                    .as_ref()
                    .is_some_and(|proof| !recheck_fixture(&fixtures, proof, now))
            {
                return Err(InspectionError::StaleEvidence);
            }
            let mut choice = choice;
            if let Some(proof) = &mut choice.proof {
                proof.fresh_until = Some(fresh_until);
            }
            Ok(SportsAdmission {
                choice,
                owner,
                owner_epoch: services.epoch(),
                schedule: Rc::downgrade(&active),
                publication,
                guide_edit,
                import,
                dismissals,
            })
        }
    }

    /// Resolves a verified live airing to its current guide row at the final handoff.
    pub fn sports_live_row(&self, approval: &SportsAdmission, now: i64) -> InspectionResult<usize> {
        if !approval
            .option()
            .confirms_live(&approval.option().event, now)
        {
            return Err(InspectionError::StaleEvidence);
        }
        self.sports_approved_row(approval, now).map(|(_, row)| row)
    }

    /// Resolves the archive occurrence and its current guide start minute.
    pub fn sports_archive_row(
        &self,
        approval: &SportsAdmission,
        now: i64,
    ) -> InspectionResult<(usize, i32)> {
        let (schedule, row) = self.sports_approved_row(approval, now)?;
        let start = Self::sports_archive_start(&*schedule, row, approval.option().airing, now)
            .ok_or(InspectionError::StaleEvidence)?;
        Ok((row, start))
    }

    /// Whether the shown lineup advertises a valid archive start for this choice.
    /// This is an affordance only and is checked against current evidence at admission.
    pub fn sports_can_start_over(&self, choice: &SportsOption, now: i64) -> bool {
        self.sports_replay_until(choice, now).is_some()
    }

    /// The last instant the lineup advertises for a currently available replay.
    pub fn sports_replay_until(&self, choice: &SportsOption, now: i64) -> Option<i64> {
        let proof = choice.proof().ok()?;
        if !(choice.is_archive_candidate()
            || proof.initially_confirmed && choice.option.status == WatchStatus::Confirmed)
            || proof.fresh_until.is_none_or(|until| now >= until)
        {
            return None;
        }
        let schedule = self.schedule();
        let row = self.sports_schedule_row(&*schedule, choice).ok()?;
        if !Self::sports_exact_listing(&*schedule, row, proof) {
            return None;
        }
        Self::sports_archive_start(&*schedule, row, proof.airing, now)?;
        Some(
            proof
                .airing
                .start()
                .saturating_add(i64::from(schedule.catchup_days(row)) * 86_400),
        )
    }

    fn sports_approved_row(
        &self,
        approval: &SportsAdmission,
        now: i64,
    ) -> InspectionResult<(Rc<dyn Schedule>, usize)> {
        let services = self.services();
        if !services.is_current()
            || services.epoch() != approval.owner_epoch
            || !std::sync::Weak::ptr_eq(&Arc::downgrade(&self.store), &approval.owner)
        {
            return Err(InspectionError::OwnerClosed);
        }
        let schedule = self.schedule();
        let proof = approval.choice.proof()?;
        let source = proof.dismissal.channel.source;
        if self.catalog.schedule_revision() != approval.publication
            || !std::rc::Weak::ptr_eq(&Rc::downgrade(&schedule), &approval.schedule)
            || crate::stored::guide_edit_revision(self, source) != approval.guide_edit
            || !crate::library::import_revision_is_current(self, source, &approval.import)
            || !approval.dismissals.iter().all(fence::Admission::current)
            || proof.fresh_until.is_none_or(|until| now >= until)
            || !recheck_fixture(&self.sports_state().fixtures, proof, now)
        {
            return Err(InspectionError::StaleEvidence);
        }
        let row = self.sports_schedule_row(&*schedule, &approval.choice)?;
        if !Self::sports_exact_listing(&*schedule, row, proof) {
            return Err(InspectionError::StaleEvidence);
        }
        Ok((schedule, row))
    }

    fn sports_exact_listing(schedule: &dyn Schedule, row: usize, proof: &LocalProof) -> bool {
        iptv_guide::combined::epg_channel(schedule, row).is_some_and(|(epg, local)| {
            epg.has_airing_with_subtitle(
                local,
                proof.airing.start(),
                proof.airing.end(),
                &proof.title,
                proof.sub_title.as_deref(),
            )
        })
    }

    fn sports_archive_start(
        schedule: &dyn Schedule,
        row: usize,
        airing: Interval,
        now: i64,
    ) -> Option<i32> {
        let days = i64::from(schedule.catchup_days(row));
        if days == 0 || now < airing.start() || now.saturating_sub(airing.start()) > days * 86_400 {
            return None;
        }
        // The minute is for the UI. Only the exact UTC window may authorize a replay.
        let start = i32::try_from(
            airing
                .start()
                .checked_sub(schedule.epoch_unix())?
                .div_euclid(60),
        )
        .ok()?;
        let (epg, local) = iptv_guide::combined::epg_channel(schedule, row)?;
        let window = iptv_guide::playback::Archive {
            start: airing.start(),
            end: airing.end(),
        };
        matches!(
            epg.resolve_archive(
                local,
                window,
                0,
                crate::time::playback_clock(now, Some(window.start)),
            )?,
            iptv_guide::playback::Resolution::Play(_)
        )
        .then_some(start)
    }
}

#[cfg(test)]
mod rollout_tests {
    use super::*;

    #[test]
    fn league_rollout_filters_hub_search_and_saved_follows() {
        for (key, enabled, team_enabled) in [
            ("nba", true, true),
            ("nfl", true, true),
            ("ncaaf", true, true),
            ("premier-league", true, true),
            ("mlb", false, false),
            ("ncaab", false, false),
            ("olympics", false, false),
            ("generated-league", false, true),
            ("NBA", false, true),
        ] {
            assert_eq!(league_enabled(key), enabled, "{key}");
            let team_keys = [
                format!("{key}:generated"),
                format!("{key}/generated"),
                format!("fixture:espn:generated-sport:{key}:generated"),
            ];
            let follows = SportsFollows::from(
                std::iter::once(SportsPreference::League(key.into()))
                    .chain(team_keys.iter().cloned().map(SportsPreference::Team))
                    .collect::<Vec<_>>(),
            );
            assert_eq!(
                follows.leagues.contains(&LeagueKey(key.into())),
                enabled,
                "{key}"
            );
            for team in team_keys {
                assert_eq!(
                    follows.teams.contains(&TeamKey(team)),
                    team_enabled,
                    "{key}"
                );
            }
        }
    }
}
