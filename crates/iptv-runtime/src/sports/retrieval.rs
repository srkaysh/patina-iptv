//! Find the unique schedule candidate for the two sides named by a guide listing.

use super::{
    directory::{self, GuideLeague},
    fixture_links::automatic,
    fixtures::FixtureRecord,
};
use crate::inspection::SportsDescriptionInput;
use iptv_core::sports::{
    AiringKind, EventStatus, Interval, Team, TeamKey,
    leagues::{LEAGUES, League, league, matchup_for},
    profile::{COMPATIBILITY_GRAMMAR, GuideGrammar, KickoffTiming, MatchupOrder},
};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
use super::fixtures::Role;

const EARLY_SECONDS: i64 = 90 * 60;
const LATE_SECONDS: i64 = 30 * 60;
const MAX_AFFIX_WORDS: usize = 4;
// Long compound names still fit comfortably within this description search.
const MAX_DESCRIPTION_NAME_WORDS: usize = 8;
const MAX_DESCRIPTION_BYTES: usize = 1024;

struct Scheduled<'a> {
    record: &'a FixtureRecord,
    kickoff: i64,
    search_window: std::ops::RangeInclusive<i64>,
    names: [BTreeSet<String>; 2],
    provider_names: Option<[BTreeSet<String>; 2]>,
    conflicting_team_id: bool,
    free_names: [BTreeSet<String>; 2],
}

impl Scheduled<'_> {
    fn names_for(&self, explicit: Option<&str>) -> &[BTreeSet<String>; 2] {
        if explicit != Some(&self.record.event.league.0)
            && let Some(names) = &self.provider_names
        {
            return names;
        }
        &self.names
    }

    fn near(&self, start: i64) -> bool {
        self.search_window.contains(&start)
    }
}

fn conflicting_provider_pair(league: &League, first: &Team, second: &Team) -> Option<[TeamKey; 2]> {
    let roster = league
        .roster
        .filter(|roster| roster.has_seasonal_provider_ids())?;
    let roster_key = |team: &Team| {
        roster.namespace.id(league.key, &team.key)?;
        Some(
            directory::team_from_name(league.key, &team.name)
                .map_or_else(|| team.key.clone(), |named| named.key),
        )
    };
    let mut names = [roster_key(first)?, roster_key(second)?];
    names.sort_unstable();
    let mut ids = [&first.key, &second.key];
    ids.sort_unstable();
    (names[0] != names[1] && [&names[0], &names[1]] != ids).then_some(names)
}

// Candidate discovery keeps the broader compatibility search and includes any
// extension of the league's verification window.
fn search_padding(timing: KickoffTiming) -> (i64, i64) {
    (
        EARLY_SECONDS.max(timing.lead_padding()),
        LATE_SECONDS.max(i64::from(timing.tolerance)),
    )
}

pub(super) fn near_start(timing: KickoffTiming, kickoff: i64, start: i64) -> bool {
    let (early, late) = search_padding(timing);
    start_window(kickoff, early, late).contains(&start)
}

fn start_window(kickoff: i64, early: i64, late: i64) -> std::ops::RangeInclusive<i64> {
    kickoff.saturating_sub(early)..=kickoff.saturating_add(late)
}

#[derive(Clone, Copy)]
struct ListingClass {
    sports: bool,
    cup: Option<super::local::guide_cups::Competition>,
}

pub(super) struct Retrieval<'a> {
    last_class: std::cell::RefCell<Option<(String, String, ListingClass)>>,
    grammar_for: fn(&str) -> &'static GuideGrammar,
    timing_for: fn(&str) -> KickoffTiming,
    report_links: Option<&'a iptv_core::sports::identity::EventLinks>,
    schedule: Vec<Scheduled<'a>>,
    by_name: BTreeMap<String, Vec<usize>>,
    weak_names: BTreeMap<String, Vec<&'a str>>,
    title_side_names: BTreeSet<String>,
    by_free_name: BTreeMap<String, Vec<usize>>,
    kickoffs: Vec<i64>,
    provider_conflicts: BTreeMap<&'static str, BTreeMap<[TeamKey; 2], Vec<i64>>>,
    search_padding: (i64, i64),
}

pub(super) enum Match<'a> {
    /// No fixture in the schedule explains this title.
    Unknown,
    /// The names occur in the schedule, but cannot establish a unique current game.
    Abstain,
    /// A unique fixture confirms that this scheduled matchup was postponed.
    Postponed,
    /// Both names and scope agree with one fixture.
    Unique(&'a FixtureRecord, NameEvidence),
}

#[derive(Clone, Copy)]
enum SearchTime {
    Start(i64),
    Airing(Interval),
    Delayed(i64),
}

impl SearchTime {
    fn start(self) -> i64 {
        match self {
            Self::Start(start) | Self::Delayed(start) => start,
            Self::Airing(interval) => interval.start(),
        }
    }

    fn includes(self, game: &Scheduled<'_>) -> bool {
        match self {
            Self::Start(start) => game.near(start),
            Self::Airing(interval) => {
                game.near(interval.start()) || Self::long_lead(game, interval)
            }
            Self::Delayed(start) => (game.kickoff.saturating_sub(EARLY_SECONDS)
                ..=game.kickoff.saturating_add(3_600))
                .contains(&start),
        }
    }

    fn long_lead(game: &Scheduled<'_>, interval: Interval) -> bool {
        !game.near(interval.start())
            && interval.contains(game.kickoff)
            && matchup_for(&game.record.event.league.0).allow_named_guide_candidates
    }
}

enum TitleSearch<'r, 'a, 't> {
    Resolved(Vec<&'r Scheduled<'a>>),
    Missing(Vec<Vec<&'t str>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NameEvidence {
    Title,
    Subtitle,
    Description,
    ScopedDescription,
    LeagueOnly,
}

impl NameEvidence {
    pub(super) fn uses_description(self) -> bool {
        matches!(self, Self::Description | Self::ScopedDescription)
    }
}

impl<'a> Retrieval<'a> {
    pub(super) fn new(records: impl IntoIterator<Item = &'a FixtureRecord>) -> Self {
        Self::with_timing(records, super::league_timing)
    }

    pub(super) fn with_timing(
        records: impl IntoIterator<Item = &'a FixtureRecord>,
        timing_for: fn(&str) -> KickoffTiming,
    ) -> Self {
        let mut schedule = Vec::new();
        let mut by_name = BTreeMap::<String, Vec<usize>>::new();
        let mut title_side_names = BTreeSet::new();
        let mut by_free_name = BTreeMap::<String, Vec<usize>>::new();
        let mut roster_aliases = BTreeMap::new();
        let mut provider_conflicts = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        let mut padding = (EARLY_SECONDS, LATE_SECONDS);
        for record in records {
            let [first, second] = record.matchup().teams() else {
                continue;
            };
            let Some(interval) = record.event.interval else {
                continue;
            };
            if first.key == second.key {
                continue;
            }
            let scope = record.event.league.0.as_str();
            if let Some(competition) = league(scope)
                && let Some(pair) = conflicting_provider_pair(competition, first, second)
            {
                provider_conflicts
                    .entry(competition.key)
                    .or_default()
                    .entry(pair)
                    .or_default()
                    .push(interval.start());
            }
            let (early, late) = search_padding(timing_for(scope));
            padding = (padding.0.max(early), padding.1.max(late));
            let scoped = matchup_for(scope).scoped_roster_aliases;
            let owners = roster_aliases.entry(scope).or_insert_with(|| {
                let entries = league(scope).into_iter().flat_map(directory::teams);
                directory::alias_owners(scope, entries, |name| name_variants(name, scope))
            });
            let mut team_names = |index: usize, team: &iptv_core::sports::Team| {
                let entry = directory::participant_entry(scope, team);
                let id = entry
                    .map(|entry| entry.key)
                    .or_else(|| directory::provider_roster_id(scope, &team.key));
                let conflict = scoped
                    && id.is_some_and(|id| {
                        owners
                            .get(&iptv_search::fold(&team.name))
                            .is_some_and(|owner| owner.is_some_and(|owner| owner != id))
                    });
                let belongs = |name: &String| match owners.get(name) {
                    // A reused provider display name must reach the matcher as a contradiction.
                    Some(Some(owner)) => conflict || id.is_none_or(|id| id == *owner),
                    Some(None) => false,
                    None => true,
                };
                let roster_names: BTreeSet<_> = entry
                    .into_iter()
                    .flat_map(directory::exact_names)
                    .flat_map(|name| name_variants(name, scope))
                    .filter(belongs)
                    .collect();
                let allows_provider = |name: &String| {
                    belongs(name) && (!scoped || entry.is_none() || roster_names.contains(name))
                };
                let mut abbreviations: BTreeSet<_> = record
                    .matchup_abbreviations
                    .get(index)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .map(iptv_search::fold)
                    .filter(|name| !name.is_empty() && allows_provider(name))
                    .collect();
                let mut names = record
                    .matchup_names
                    .get(index)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .chain(std::iter::once(team.name.as_str()))
                    .flat_map(|name| name_variants(name, scope))
                    .filter(allows_provider)
                    .collect::<BTreeSet<_>>();
                let provider_names = scoped.then(|| names.union(&abbreviations).cloned().collect());
                if !scoped {
                    names.extend(roster_names.iter().cloned());
                    abbreviations.extend(
                        entry
                            .map(|entry| iptv_search::fold(entry.initials))
                            .filter(belongs),
                    );
                }
                let free_names: BTreeSet<_> = names
                    .difference(&abbreviations)
                    .filter(|name| name.chars().count() >= 4)
                    .cloned()
                    .collect();
                names.extend(roster_names);
                title_side_names.extend(names.iter().cloned());
                names.extend(abbreviations);
                (names, free_names, provider_names, conflict)
            };
            let (first_names, first_free, first_provider, first_conflict) = team_names(0, first);
            let (second_names, second_free, second_provider, second_conflict) =
                team_names(1, second);
            for name in first_names.union(&second_names) {
                by_name
                    .entry(name.clone())
                    .or_default()
                    .push(schedule.len());
            }
            for name in first_free.union(&second_free) {
                by_free_name
                    .entry(name.clone())
                    .or_default()
                    .push(schedule.len());
            }
            schedule.push(Scheduled {
                record,
                kickoff: interval.start(),
                search_window: start_window(interval.start(), early, late),
                names: [first_names, second_names],
                provider_names: first_provider
                    .zip(second_provider)
                    .map(|(first, second)| [first, second]),
                conflicting_team_id: first_conflict || second_conflict,
                free_names: [first_free, second_free],
            });
        }
        let mut weak_names: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for (scope, owners) in roster_aliases {
            for (name, owner) in owners {
                if owner.is_none() {
                    weak_names.entry(name).or_default().push(scope);
                }
            }
        }
        let mut kickoffs: Vec<_> = schedule.iter().map(|game| game.kickoff).collect();
        kickoffs.sort_unstable();
        kickoffs.dedup();
        Self {
            grammar_for: |key| matchup_for(key).grammar,
            timing_for,
            report_links: None,
            schedule,
            by_name,
            weak_names,
            title_side_names,
            by_free_name,
            kickoffs,
            provider_conflicts,
            last_class: Default::default(),
            search_padding: padding,
        }
    }

    pub(super) fn timing(&self, key: &str) -> KickoffTiming {
        (self.timing_for)(key)
    }

    // Reporting recognizes verified aliases without dropping the names each supplies.
    #[cfg(feature = "native")]
    pub(super) fn with_report_links(
        mut self,
        links: &'a iptv_core::sports::identity::EventLinks,
    ) -> Self {
        self.report_links = Some(links);
        self
    }

    fn same_game(&self, first: &FixtureRecord, second: &FixtureRecord) -> bool {
        first.identity == second.identity
            || self.report_links.is_some_and(|links| {
                first.event.league == second.event.league
                    && links
                        .canonical(&first.event.key)
                        .is_some_and(|key| links.canonical(&second.event.key) == Some(key))
            })
    }

    // Guide slots often repeat the same labels. Share only their classification
    // across the description and retention passes. Kickoff, station, subtitle,
    // broadcast flags and description are still evaluated for each airing.
    fn classify(&self, title: &str, category: &str) -> ListingClass {
        let mut last = self.last_class.borrow_mut();
        if let Some((name, kind, class)) = last.as_ref()
            && name == title
            && kind == category
        {
            return *class;
        }
        let class = ListingClass {
            sports: directory::is_sports_listing(title, category),
            cup: super::local::guide_cups::Competition::find(title, category),
        };
        *last = Some((title.to_owned(), category.to_owned(), class));
        class
    }

    pub(super) fn retains_listing(
        &self,
        title: &str,
        subtitle: Option<&str>,
        category: &str,
        description: Option<&str>,
        start: i64,
    ) -> bool {
        let class = self.classify(title, category);
        class.sports
            || class.cup.is_some()
            || self.may_retain(title, subtitle, category, description, start)
    }

    pub(super) fn may_retain(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        description: Option<&str>,
        start: i64,
    ) -> bool {
        if self.by_name.is_empty() {
            return false;
        }
        let title = self.guide_title(title, category);
        let subtitle = sub_title
            .filter(|_| self.has_near_kickoff(start))
            .map(|text| subtitle_matchup(text, title.grammar));
        let title_has_delimiter = title.has_delimiter();
        if !title_has_delimiter && subtitle.is_none() {
            return false;
        }
        let matchup = title.matchup();
        let allows = |key: &str| matchup.allows_with(subtitle.as_ref(), key, None);
        let explicit = matchup
            .competition()
            .or_else(|| subtitle.as_ref().and_then(Matchup::competition));
        title_has_delimiter
            && !self
                .candidates(&matchup, description, start, &allows, explicit)
                .0
                .is_empty()
            || subtitle.as_ref().is_some_and(|subtitle| {
                self.paired_games(subtitle, &allows, explicit)
                    .iter()
                    .any(|game| game.near(start))
            })
    }

    pub(super) fn league_only_games(
        &self,
        title: &str,
        subtitle: Option<&str>,
        category: &str,
        description: Option<&str>,
        start: i64,
    ) -> Vec<&'a FixtureRecord> {
        if self.kickoffs.binary_search(&start).is_err() {
            return Vec::new();
        }
        let title = self.guide_title(title, category);
        let Some(scope) = league_only_scope(&title) else {
            return Vec::new();
        };
        if subtitle.is_some_and(|text| !subtitle_matchup(text, title.grammar).allows(scope, None))
            || subtitle.into_iter().chain(description).any(|text| {
                if text.len() > MAX_DESCRIPTION_BYTES
                    || has_explicit_matchup_separator(text, title.grammar)
                {
                    return true;
                }
                let text = iptv_search::fold(text);
                name_spans(&text, &word_starts(&text))
                    .any(|(_, _, name)| self.name_in_scope(scope, name))
            })
        {
            return Vec::new();
        }
        self.description_games(scope, start)
            .filter(|game| {
                game.kickoff == start
                    && !game.conflicting_team_id
                    && matches!(
                        game.record.event.status,
                        EventStatus::Scheduled | EventStatus::Live | EventStatus::Final
                    )
            })
            .map(|game| game.record)
            .collect()
    }

    pub(super) fn wants_description(&self, listing: &SportsDescriptionInput<'_>) -> bool {
        if let Some(cup) = self.classify(listing.title, listing.category).cup {
            return cup.first_run(listing.title, listing.category, listing.broadcast);
        }

        if !self.has_near_kickoff(listing.start) {
            return false;
        }
        let title = self.guide_title(listing.title, listing.category);
        let kind = directory::listing_kind(
            &title.folded,
            &title.context,
            listing.broadcast,
            title.grammar,
        );
        if matches!(
            kind,
            AiringKind::Replay | AiringKind::Studio | AiringKind::Placeholder
        ) || listing
            .sub_title
            .is_some_and(|text| directory::subtitle_exclusion(text, title.grammar).is_some())
        {
            return false;
        }
        let league_only = league_only_scope(&title);
        let has_delimiter = title.has_delimiter();
        let subtitle = listing
            .sub_title
            .map(|text| subtitle_matchup(text, title.grammar));
        let matchup = title.matchup();
        let station_gender = listing
            .verified_station
            .and_then(|station| directory::gender(station, &iptv_search::fold(station)));
        let allows = |key: &str| matchup.allows_with(subtitle.as_ref(), key, station_gender);
        let explicit = matchup
            .competition()
            .or_else(|| subtitle.as_ref().and_then(Matchup::competition));
        if subtitle
            .as_ref()
            .is_some_and(|subtitle| !self.paired_games(subtitle, &allows, explicit).is_empty())
        {
            return false;
        }
        if let Some(scope) = self.description_scope(&matchup) {
            let for_candidate = league_only == Some(scope);
            return (kind == AiringKind::FirstRun || for_candidate)
                && !directory::lists_multiple_games(listing.title, listing.sub_title)
                && allows(scope)
                && !listing
                    .sub_title
                    .zip(subtitle.as_ref())
                    .is_some_and(|(text, subtitle)| {
                        self.guide_pair(subtitle, scope).is_some()
                            || self.subtitle_asserts_pair(text, subtitle, &allows, explicit)
                    })
                && listing.verified_station.is_some_and(|name| {
                    !name.trim().is_empty() && !super::local::shifted_edition(name, matchup.grammar)
                })
                && listing
                    .published_end
                    .and_then(|end| Interval::new(listing.start, end))
                    .is_some_and(|interval| {
                        self.description_games(scope, listing.start).any(|game| {
                            !matches!(
                                game.record.event.status,
                                EventStatus::Canceled
                                    | EventStatus::Postponed
                                    | EventStatus::Unknown
                            ) && ((for_candidate && game.kickoff == listing.start)
                                || (kind == AiringKind::FirstRun
                                    && self.unique_description_slot(scope, game)
                                    && game.record.event.interval.is_some_and(|fixture| {
                                        fixture.overlaps(interval)
                                            && self.timing(scope).aligns_airing(
                                                game.kickoff,
                                                interval.start(),
                                                Some(interval),
                                            )
                                    })))
                        })
                    });
        }
        has_delimiter
            && matches!(self.title_search(&matchup, listing.start, &allows, explicit), TitleSearch::Missing(hints)
                if matchup.sports_listing || hints.iter().any(|side| !side.is_empty()))
            && self
                .schedule
                .iter()
                .any(|game| game.near(listing.start) && allows(&game.record.event.league.0))
    }

    #[cfg(test)]
    fn needs_description(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        start: i64,
    ) -> bool {
        self.wants_description(&SportsDescriptionInput {
            title,
            sub_title,
            category,
            broadcast: iptv_epg::Broadcast::Unknown,
            start,
            published_end: None,
            verified_station: None,
        })
    }

    fn guide_title<'t>(&self, title: &'t str, category: &'t str) -> GuideTitle<'t> {
        let context = iptv_search::fold(category);
        let (folded, grammar) = directory::scoped_title_using(title, &context, self.grammar_for);
        GuideTitle {
            raw: title,
            category,
            folded,
            context,
            grammar,
        }
    }

    pub(super) fn find(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        station: &str,
        description: Option<&str>,
        start: i64,
    ) -> Match<'a> {
        self.find_for(
            title,
            sub_title,
            category,
            station,
            description,
            SearchTime::Start(start),
        )
    }

    pub(super) fn find_listing(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        station: &str,
        description: Option<&str>,
        airing: Interval,
    ) -> Match<'a> {
        let start = airing.start();
        let found = self.find(title, sub_title, category, station, description, start);
        if matches!(found, Match::Unique(..) | Match::Postponed)
            || !self
                .schedule
                .iter()
                .any(|game| SearchTime::long_lead(game, airing))
        {
            return found;
        }
        self.find_for(
            title,
            sub_title,
            category,
            station,
            description,
            SearchTime::Airing(airing),
        )
    }

    fn find_for(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        station: &str,
        description: Option<&str>,
        search: SearchTime,
    ) -> Match<'a> {
        let start = search.start();
        let title = self.guide_title(title, category);
        if description.is_none()
            && !title.has_delimiter()
            && sub_title.is_none_or(|text| !has_matchup_delimiter(text, title.grammar))
        {
            return Match::Unknown;
        }
        let subtitle_parsed = sub_title.map(|text| subtitle_matchup(text, title.grammar));
        let matchup = title.matchup();
        let subtitle = sub_title.zip(subtitle_parsed.as_ref());
        let sub_matchup = subtitle.map(|(_, parsed)| parsed);
        let channel = iptv_search::fold(station);
        let channel_gender = directory::gender(station, &channel);
        let guide_league = matchup.competition();
        if matchup.has_explicit_conflict(channel_gender)
            || sub_matchup.is_some_and(|subtitle| {
                subtitle.has_explicit_conflict(channel_gender)
                    || !matchup.league.compatible(subtitle.league)
                    || guide_league.is_some_and(|key| !subtitle.allows(key, channel_gender))
                    || subtitle
                        .competition()
                        .is_some_and(|key| !matchup.allows(key, channel_gender))
                    || !matchup.genders_agree(subtitle, channel_gender)
            })
        {
            return Match::Abstain;
        }
        let scopes = std::iter::once(&matchup).chain(sub_matchup);
        let station_college = directory::college_basketball_station(&channel);
        if (station_college
            || scopes
                .clone()
                .any(|field| field.league == LeagueHint::League(GuideLeague::CollegeBasketball)))
            && !scopes.clone().any(|field| {
                field.competition().is_some() || field.gender_cues(channel_gender).next().is_some()
            })
        {
            // The visible fixture window can cover only one competition.
            // Require scope evidence before picking a college game from an umbrella tag.
            return Match::Abstain;
        }
        let station_allows =
            |key: &str| !station_college || GuideLeague::CollegeBasketball.accepts(key);
        if guide_league.is_some_and(|key| !station_allows(key)) {
            return Match::Abstain;
        }
        let allows = |key: &str| {
            station_allows(key) && matchup.allows_with(sub_matchup, key, channel_gender)
        };
        // A fresh, aligned fixture with these names and different IDs
        // contradicts the guide-only roster pair.
        if self.provider_conflicts.iter().any(|(&key, pairs)| {
            allows(key)
                && self
                    .guide_pair(&matchup, key)
                    .and_then(|pair| pairs.get(&pair))
                    .is_some_and(|kickoffs| {
                        let timing = self.timing(key);
                        kickoffs
                            .iter()
                            .any(|&kickoff| timing.aligns(kickoff, start))
                    })
        }) {
            return Match::Abstain;
        }
        let explicit = guide_league.or_else(|| sub_matchup.and_then(Matchup::competition));
        let in_scope = |game: &&Scheduled<'_>| allows(&game.record.event.league.0);
        let (mut candidates, evidence) = if let Some((text, subtitle)) = subtitle {
            let mut games = self.paired_games(subtitle, &allows, explicit);
            let guide_pair = guide_league.and_then(|key| self.guide_pair(subtitle, key));
            let asserts_match = !games.is_empty()
                || guide_pair.is_some()
                || self.subtitle_asserts_pair(text, subtitle, &allows, explicit);
            if asserts_match && matchup.pairs().next().is_some() {
                let mut title_games = self.paired_games(&matchup, &allows, explicit);
                title_games.retain(in_scope);
                games.retain(in_scope);
                if title_games.is_empty()
                    && games.is_empty()
                    && guide_league.is_some_and(|key| {
                        guide_pair.is_some() && guide_pair == self.guide_pair(&matchup, key)
                    })
                {
                    // An unrelated or empty schedule cannot discredit an
                    // exact, independently verified guide matchup.
                    return Match::Unknown;
                }
                title_games.retain(|title_game| {
                    games
                        .iter()
                        .any(|game| self.same_game(game.record, title_game.record))
                });
                if title_games.is_empty() {
                    return Match::Abstain;
                }
                (title_games, NameEvidence::Title)
            } else if asserts_match {
                (games, NameEvidence::Subtitle)
            } else {
                self.candidates(&matchup, description, start, &allows, explicit)
            }
        } else {
            self.candidates(&matchup, description, start, &allows, explicit)
        };
        if candidates.is_empty() {
            return Match::Unknown;
        }
        candidates.retain(|game| in_scope(game) && search.includes(game));

        if evidence == NameEvidence::Title
            && let Some(subtitle) = sub_matchup
        {
            narrow_by_venue(&mut candidates, &matchup, subtitle);
        }
        let guide_pair = explicit
            .filter(|league| matchup_for(league).scoped_roster_aliases)
            .and_then(|league| {
                let names = if evidence == NameEvidence::Subtitle {
                    sub_matchup?
                } else {
                    &matchup
                };
                self.guide_pair(names, league)
            });
        let mut matching = None;
        for game in candidates {
            let contradicts_guide = guide_pair.as_ref().is_some_and(|guide_pair| {
                let scheduled = automatic::canonical_teams(game.record).map(|mut pair| {
                    pair.sort_unstable();
                    pair
                });
                scheduled.as_ref() != Some(guide_pair)
            });
            if contradicts_guide
                || game.conflicting_team_id
                || matches!(
                    game.record.event.status,
                    EventStatus::Canceled | EventStatus::Unknown
                )
                || matching.is_some_and(|prior: &FixtureRecord| !self.same_game(prior, game.record))
            {
                return Match::Abstain;
            }
            if self.report_links.is_some()
                && matching.is_some_and(|prior| {
                    prior.event.interval.is_some_and(|interval| {
                        interval.start().abs_diff(start) <= game.kickoff.abs_diff(start)
                    })
                })
            {
                continue;
            }
            matching = Some(game.record);
        }
        match matching {
            Some(record) if record.event.status == EventStatus::Postponed => Match::Postponed,
            Some(record) => Match::Unique(record, evidence),
            None => Match::Abstain,
        }
    }

    /// Match both names of a later listing for display only. This has a wider
    /// window than retrieval and grants no evidence for a tunable airing.
    pub(super) fn delayed_display(
        &self,
        title: &str,
        sub_title: Option<&str>,
        category: &str,
        station: &str,
        league: &str,
        start: i64,
    ) -> Option<&'a FixtureRecord> {
        let title = title.trim_end().strip_suffix(" +1").unwrap_or(title);
        let matchup = self.guide_title(title, category).matchup();
        if matchup.competition()? != league {
            return None;
        }
        let Match::Unique(record, NameEvidence::Title) = self.find_for(
            title,
            sub_title,
            category,
            station,
            None,
            SearchTime::Delayed(start),
        ) else {
            return None;
        };
        let kickoff = record.event.interval?.start();
        record.matchup().venue_order()?;
        (record.event.league.0 == league && start.saturating_sub(kickoff) > LATE_SECONDS)
            .then_some(record)
    }

    fn candidates(
        &self,
        matchup: &Matchup,
        description: Option<&str>,
        start: i64,
        allows: &impl Fn(&str) -> bool,
        explicit: Option<&str>,
    ) -> (Vec<&Scheduled<'a>>, NameEvidence) {
        if let Some(scope) = self.description_scope(matchup) {
            let candidates = description
                .filter(|text| text.len() <= MAX_DESCRIPTION_BYTES)
                .filter(|_| allows(scope))
                .map_or_else(Vec::new, |text| {
                    // Keep dashes distinct from explicit matchup words so
                    // programme notes can follow a pair without adding one.
                    let text = text
                        .replace('@', " at ")
                        .replace(" - ", "—")
                        .replace('–', "—");
                    let folded = text
                        .split('—')
                        .map(iptv_search::fold)
                        .collect::<Vec<_>>()
                        .join(" — ");
                    self.scoped_description_candidates(matchup.grammar, scope, &folded, start)
                });
            return (candidates, NameEvidence::ScopedDescription);
        }
        match self.title_search(matchup, start, allows, explicit) {
            TitleSearch::Resolved(candidates) => (candidates, NameEvidence::Title),
            TitleSearch::Missing(hints) => {
                let candidates = description
                    .filter(|description| description.len() <= MAX_DESCRIPTION_BYTES)
                    .filter(|_| matchup.sports_listing || hints.iter().any(|side| !side.is_empty()))
                    .map(iptv_search::fold)
                    .filter(|description| !description.is_empty())
                    .map_or_else(Vec::new, |description| {
                        let text = format!("{} | {description}", matchup.folded_title);
                        self.complete(&text, start, &hints, matchup.sports_listing)
                    });
                (candidates, NameEvidence::Description)
            }
        }
    }

    fn description_scope(&self, matchup: &Matchup) -> Option<&'static str> {
        let scope = matchup.description_scope()?;
        let names_club = matchup.bodies.iter().any(|body| {
            name_spans(body, &word_starts(body)).any(|(_, _, name)| self.name_in_scope(scope, name))
        });
        (!names_club).then_some(scope)
    }

    fn name_in_scope(&self, scope: &str, name: &str) -> bool {
        self.by_name.get(name).is_some_and(|indices| {
            indices
                .iter()
                .any(|&index| self.schedule[index].record.event.league.0 == scope)
        }) || directory::team_from_name(scope, name).is_some()
    }

    fn description_games<'r>(
        &'r self,
        scope: &'r str,
        start: i64,
    ) -> impl Iterator<Item = &'r Scheduled<'a>> {
        self.schedule
            .iter()
            .filter(move |game| game.record.event.league.0 == scope && game.near(start))
    }

    fn unique_description_slot(&self, scope: &str, candidate: &Scheduled<'_>) -> bool {
        // A league-only title leaves simultaneous fixtures indistinguishable.
        self.description_games(scope, candidate.kickoff)
            .all(|game| {
                game.kickoff != candidate.kickoff || self.same_game(game.record, candidate.record)
            })
    }

    fn scoped_description_candidates(
        &self,
        grammar: &GuideGrammar,
        scope: &str,
        description: &str,
        start: i64,
    ) -> Vec<&Scheduled<'a>> {
        // A second explicit pairing can describe a game outside the fetched slate.
        let pair_count = grammar
            .separators
            .iter()
            .map(|separator| (separator.text, separator.venue_order.is_some()))
            .chain(std::iter::once((" — ", true)))
            .flat_map(|(separator, can_be_metadata)| {
                description
                    .match_indices(separator)
                    .filter(move |&(at, token)| {
                        if !can_be_metadata {
                            return true;
                        }
                        let left = &description[..at];
                        let right = &description[at + token.len()..];
                        let paired_club = grammar
                            .separators
                            .iter()
                            .map(|prior| prior.text)
                            .chain(std::iter::once(" — "))
                            .filter_map(|prior| left.rsplit_once(prior).map(|(_, tail)| tail))
                            .min_by_key(|tail| tail.len());
                        // A venue tail directly after an already named club is
                        // part of that pair unless it starts with another club.
                        if paired_club.is_some_and(|club| self.name_in_scope(scope, club))
                            && !name_spans(right, &word_starts(right))
                                .take_while(|(start, _, _)| *start == 0)
                                .any(|(_, _, name)| self.name_in_scope(scope, name))
                        {
                            return false;
                        }
                        let mut preceding = left.split_whitespace().rev();
                        match preceding.next() {
                            Some(
                                "live" | "kickoff" | "tipoff" | "coverage" | "start" | "starts",
                            ) => false,
                            Some("off") if preceding.next() == Some("kick") => false,
                            Some(word)
                                if separator == " — "
                                    && word.starts_with(|c: char| c.is_ascii_digit()) =>
                            {
                                false
                            }
                            _ => venue_pair_words(left, right),
                        }
                    })
            })
            .take(2)
            .count();
        if pair_count > 1 || directory::has_phrase(description, "matches include") {
            return Vec::new();
        }
        let mut candidates =
            self.mentioned_games(description, |game| game.record.event.league.0 == scope);
        let mut pairs = candidates.iter().filter_map(|game| {
            let [first, second] = game.record.event.participants.as_slice() else {
                return None;
            };
            let mut pair = [&first.key, &second.key];
            pair.sort_unstable();
            Some(pair)
        });
        if let Some(pair) = pairs.next()
            && pairs.any(|other| other != pair)
        {
            return Vec::new();
        }
        candidates.retain(|game| game.near(start));
        if candidates
            .iter()
            .any(|candidate| !self.unique_description_slot(scope, candidate))
        {
            return Vec::new();
        }
        candidates
    }

    fn weak_in_scope(&self, name: &str, allows: &impl Fn(&str) -> bool) -> bool {
        self.weak_names
            .get(name)
            .is_some_and(|scopes| scopes.iter().any(|scope| allows(scope)))
    }

    fn weak_aliases<'b>(
        &'b self,
        allows: &'b impl Fn(&str) -> bool,
    ) -> impl Iterator<Item = &'b str> {
        self.weak_names
            .iter()
            .filter(|(_, scopes)| scopes.iter().any(|scope| allows(scope)))
            .map(|(name, _)| name.as_str())
    }

    fn subtitle_asserts_pair(
        &self,
        text: &str,
        subtitle: &Matchup,
        allows: &impl Fn(&str) -> bool,
        explicit: Option<&str>,
    ) -> bool {
        subtitle.pairs().next().is_some() && has_explicit_matchup_separator(text, subtitle.grammar)
            || subtitle.pairs().any(|(first, second)| {
                !self.side_names(first, allows, explicit).is_empty()
                    && !self.side_names(second, allows, explicit).is_empty()
            })
    }

    fn paired_games(
        &self,
        matchup: &Matchup,
        allows: &impl Fn(&str) -> bool,
        explicit: Option<&str>,
    ) -> Vec<&Scheduled<'a>> {
        let known_side = |side| {
            if self.has_name(side, explicit) {
                Some(side)
            } else {
                subtitle_team(side, matchup.grammar, self.weak_aliases(allows))
            }
        };
        matchup
            .pairs()
            .filter_map(|(first, second)| known_side(first).zip(known_side(second)))
            .filter(|(first, second)| {
                self.by_name.contains_key(*first) && self.by_name.contains_key(*second)
            })
            .flat_map(|(first, second)| self.pair(&[first], &[second], explicit))
            .collect()
    }

    fn guide_pair(
        &self,
        matchup: &Matchup,
        league: &str,
    ) -> Option<[iptv_core::sports::TeamKey; 2]> {
        let allows = |scope: &str| scope == league;
        matchup.pairs().find_map(|(first, second)| {
            let resolve = |name| {
                if self.weak_in_scope(name, &allows) {
                    return None;
                }
                directory::team_from_name(league, name).or_else(|| {
                    let name = subtitle_team(name, matchup.grammar, self.weak_aliases(&allows))?;
                    directory::team_from_name(league, name)
                })
            };
            let mut keys = [resolve(first)?.key, resolve(second)?.key];
            keys.sort_unstable();
            (keys[0] != keys[1]).then_some(keys)
        })
    }

    fn title_search<'r, 't>(
        &'r self,
        matchup: &'t Matchup,
        start: i64,
        allows: &impl Fn(&str) -> bool,
        explicit: Option<&str>,
    ) -> TitleSearch<'r, 'a, 't> {
        if matchup.has_explicit_conflict(None) {
            return TitleSearch::Resolved(Vec::new());
        }
        let mut incomplete = Vec::new();
        let mut contradictory = false;
        let mut candidates = Vec::new();
        for (first, second) in matchup.pairs() {
            let first = self.side_names(first, allows, explicit);
            let second = self.side_names(second, allows, explicit);
            if first.is_empty() || second.is_empty() {
                incomplete.push(if first.is_empty() { second } else { first });
            } else {
                let exact = self.pair(&first, &second, explicit);
                contradictory |= exact.is_empty();
                candidates.extend(exact);
            }
        }
        if !candidates.is_empty()
            || incomplete.is_empty()
            || contradictory
            || !self.has_near_kickoff(start)
        {
            return TitleSearch::Resolved(candidates);
        }
        candidates = self.complete(&matchup.folded_title, start, &incomplete, true);
        if candidates.is_empty() {
            TitleSearch::Missing(incomplete)
        } else {
            TitleSearch::Resolved(candidates)
        }
    }

    fn has_near_kickoff(&self, start: i64) -> bool {
        let (early, late) = self.search_padding;
        let earliest = start.saturating_sub(late);
        let latest = start.saturating_add(early);
        let next = self.kickoffs.partition_point(|kickoff| *kickoff < earliest);
        self.kickoffs
            .get(next)
            .is_some_and(|kickoff| *kickoff <= latest)
    }

    fn complete(
        &self,
        text: &str,
        start: i64,
        hints: &[Vec<&str>],
        allow_unnamed_side: bool,
    ) -> Vec<&Scheduled<'a>> {
        let allow_unnamed_side = allow_unnamed_side && hints.iter().all(Vec::is_empty);
        self.mentioned_games(text, |game| game.near(start))
            .into_iter()
            .filter(|game| {
                // Keep a team supplied by a recognizable half of the title even
                // when the other name was only available in free text.
                hints.iter().any(|side| {
                    (side.is_empty() && allow_unnamed_side)
                        || side
                            .iter()
                            .any(|hint| game.names.iter().any(|names| names.contains(*hint)))
                })
            })
            .collect()
    }

    fn mentioned_games(
        &self,
        text: &str,
        accepts: impl Fn(&Scheduled<'_>) -> bool,
    ) -> Vec<&Scheduled<'a>> {
        let mut hits = BTreeMap::<usize, [Option<(usize, usize)>; 2]>::new();
        let mut weak_until = BTreeMap::<&str, usize>::new();
        for (start, end, name) in name_spans(text, &word_starts(text)) {
            // Longer spans come first. A shared phrase cannot provide
            // evidence through a shorter alias contained within it.
            for &scope in self.weak_names.get(name).into_iter().flatten() {
                let until = weak_until.entry(scope).or_default();
                *until = (*until).max(end);
            }
            for &index in self.by_free_name.get(name).into_iter().flatten() {
                let game = &self.schedule[index];
                if !accepts(game)
                    || weak_until
                        .get(game.record.event.league.0.as_str())
                        .is_some_and(|until| end <= *until)
                {
                    continue;
                }
                let [left, right] = &game.free_names;
                let side = match (left.contains(name), right.contains(name)) {
                    (true, false) => 0,
                    (false, true) => 1,
                    _ => continue,
                };
                let before = &mut hits.entry(index).or_default()[side];
                // Latest start and earliest end let us test for two
                // non-overlapping mentions without retaining every hit.
                *before = Some(before.map_or((start, end), |(last_start, first_end)| {
                    (last_start.max(start), first_end.min(end))
                }));
            }
        }
        hits.into_iter()
            .filter_map(|(index, [left, right])| {
                let ((left_start, left_end), (right_start, right_end)) = left.zip(right)?;
                (left_end <= right_start || right_end <= left_start)
                    .then_some(&self.schedule[index])
            })
            .collect()
    }

    fn has_name(&self, name: &str, explicit: Option<&str>) -> bool {
        self.by_name.get(name).is_some_and(|indexes| {
            indexes.iter().any(|&index| {
                self.schedule[index]
                    .names_for(explicit)
                    .iter()
                    .any(|names| names.contains(name))
            })
        })
    }

    fn side_names<'b>(
        &self,
        side: &'b str,
        allows: &impl Fn(&str) -> bool,
        explicit: Option<&str>,
    ) -> Vec<&'b str> {
        if self.has_name(side, explicit) {
            return vec![side];
        }
        if self.weak_in_scope(side, allows) {
            return Vec::new();
        }
        let mut starts = vec![0];
        starts.extend(side.match_indices(' ').map(|(at, _)| at + 1));
        starts.push(side.len() + 1);
        let words = starts.len() - 1;
        for omitted in 1..=MAX_AFFIX_WORDS.min(words.saturating_sub(1)) {
            let mut names = Vec::new();
            for prefix in 0..=omitted {
                let suffix = omitted - prefix;
                let name = &side[starts[prefix]..starts[words - suffix] - 1];
                // A title side can contain a short team name and a ranking.
                let available =
                    self.title_side_names.contains(name) && self.has_name(name, explicit);
                if available || self.weak_in_scope(name, allows) {
                    names.push(name);
                }
            }
            if !names.is_empty() {
                // Use the longest distinct name(s) on this side. A shorter
                // mascot within a school name cannot pick a different team.
                names.retain(|name| {
                    self.title_side_names.contains(*name) && self.has_name(name, explicit)
                });
                return names;
            }
        }
        Vec::new()
    }

    fn pair<'b>(
        &'b self,
        first: &[&str],
        second: &[&str],
        explicit: Option<&str>,
    ) -> Vec<&'b Scheduled<'a>> {
        let mut candidates = Vec::new();
        for &first in first {
            for &second in second {
                if first == second {
                    continue;
                }
                // Each side must distinguish its team from the opponent.
                candidates.extend(self.by_name[first].iter().filter_map(|index| {
                    let game = &self.schedule[*index];
                    let [left, right] = game.names_for(explicit);
                    let distinct = |a: &BTreeSet<String>, b: &BTreeSet<String>| {
                        a.contains(first)
                            && !b.contains(first)
                            && b.contains(second)
                            && !a.contains(second)
                    };
                    (distinct(left, right) || distinct(right, left)).then_some(game)
                }));
            }
        }
        candidates
    }
}

fn word_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices(' ').map(|(index, _)| index + 1));
    starts.push(text.len() + 1);
    starts
}

fn name_spans<'a>(
    text: &'a str,
    starts: &'a [usize],
) -> impl Iterator<Item = (usize, usize, &'a str)> {
    starts[..starts.len() - 1]
        .iter()
        .enumerate()
        .flat_map(move |(word, &start)| {
            let limit = starts.len().min(word + 1 + MAX_DESCRIPTION_NAME_WORDS);
            starts[word + 1..limit].iter().rev().map(move |&next| {
                let end = next - 1;
                (start, end, &text[start..end])
            })
        })
}

// An explicit competition plus a second ordered name pair can corroborate venue.
// Retain ambiguity when a candidate's roles are unknown or its participants differ.
fn narrow_by_venue(games: &mut Vec<&Scheduled<'_>>, title: &Matchup, subtitle: &Matchup) {
    if !title.grammar.corroborated_venue || title.competition().is_none() {
        return;
    }
    let (Some(title_pair), Some(subtitle_pair)) = (title.venue_pair(), subtitle.venue_pair())
    else {
        return;
    };
    let mut pair = None;
    let mut orientations = Vec::with_capacity(games.len());
    for game in games.iter() {
        let Some(order) = fixture_order(game.record) else {
            return;
        };
        let [first, second] = game.record.matchup().teams() else {
            return;
        };
        let mut keys = [&first.key, &second.key];
        keys.sort_unstable();
        if pair.replace(keys).is_some_and(|prior| prior != keys) {
            return;
        }
        let names = order.away_home(&game.free_names[0], &game.free_names[1]);
        let orientation = |[away, home]: [&str; 2]| match (
            names[0].contains(away) && names[1].contains(home),
            names[1].contains(away) && names[0].contains(home),
        ) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        };
        let Some(matches) = orientation(title_pair) else {
            return;
        };
        let Some(subtitle_matches) = orientation(subtitle_pair) else {
            return;
        };
        if subtitle_matches != matches {
            games.clear();
            return;
        }
        orientations.push(matches);
    }
    let mut keep = orientations.into_iter();
    games.retain(|_| keep.next() == Some(true));
}

fn fixture_order(record: &FixtureRecord) -> Option<MatchupOrder> {
    record.matchup().venue_order()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeagueHint {
    Unspecified,
    Sport(&'static str),
    Football,
    League(GuideLeague),
    Conflict,
}

impl LeagueHint {
    fn for_category(category: &str) -> Self {
        if category == "football" {
            return Self::Football;
        }
        let sport = COMPATIBILITY_GRAMMAR
            .sport_categories
            .iter()
            .find_map(|&(cue, sport)| (category == cue).then_some(sport));
        if let Some(sport) = sport {
            Self::Sport(sport)
        } else if let Some(league) = directory::category_league(category) {
            Self::League(league)
        } else {
            Self::Unspecified
        }
    }

    fn accepts(self, key: &str) -> bool {
        match self {
            Self::Unspecified => true,
            Self::Sport(sport) => league(key)
                .and_then(|entry| entry.espn)
                .is_some_and(|espn| espn.sport == sport),
            Self::Football => league(key)
                .and_then(|entry| entry.espn)
                .is_some_and(|espn| COMPATIBILITY_GRAMMAR.football_sports.contains(&espn.sport)),
            Self::League(label) => label.accepts(key),
            Self::Conflict => false,
        }
    }

    fn compatible(self, other: Self) -> bool {
        self == Self::Unspecified
            || other == Self::Unspecified
            || LEAGUES
                .iter()
                .any(|league| self.accepts(league.key) && other.accepts(league.key))
    }

    fn from_title_and_category(
        title: Option<GuideLeague>,
        title_text: &str,
        category: &str,
    ) -> Self {
        let category = Self::for_category(category);
        if let Some(GuideLeague::Competition(league)) = title
            && let Some(sport) = league.matchup.guide_scope.generic_sport()
        {
            let sport_hint = Self::Sport(sport);
            return match category {
                Self::Unspecified => sport_hint,
                Self::Football if COMPATIBILITY_GRAMMAR.football_sports.contains(&sport) => {
                    sport_hint
                }
                hint if hint == sport_hint => sport_hint,
                Self::League(GuideLeague::Competition(entry)) if sport_hint.accepts(entry.key) => {
                    category
                }
                _ => Self::Conflict,
            };
        }
        match title {
            Some(GuideLeague::CollegeBasketball) => match category {
                Self::Unspecified
                | Self::Sport("basketball")
                | Self::League(GuideLeague::CollegeBasketball) => {
                    Self::League(GuideLeague::CollegeBasketball)
                }
                Self::League(GuideLeague::Competition(league))
                    if GuideLeague::CollegeBasketball.accepts(league.key) =>
                {
                    category
                }
                _ => Self::Conflict,
            },
            Some(GuideLeague::Competition(title)) if !category.accepts(title.key) => Self::Conflict,
            Some(title) => Self::League(title),
            None => {
                let title = Self::for_category(title_text);
                match (title, category) {
                    (Self::Unspecified, _) => category,
                    (_, Self::Unspecified) => title,
                    _ if !title.compatible(category) => Self::Conflict,
                    (_, Self::Football) => title,
                    _ => category,
                }
            }
        }
    }
}

struct GuideTitle<'a> {
    raw: &'a str,
    category: &'a str,
    folded: String,
    context: String,
    grammar: &'static GuideGrammar,
}

impl GuideTitle<'_> {
    fn has_delimiter(&self) -> bool {
        has_matchup_delimiter(self.raw, self.grammar)
    }

    fn matchup(self) -> Matchup {
        Matchup::from_folded(
            self.raw,
            self.folded,
            self.category,
            &self.context,
            self.grammar,
        )
    }
}

fn league_only_scope(title: &GuideTitle<'_>) -> Option<&'static str> {
    let unmarked = directory::strip_new_league_prefix(
        directory::strip_title_markers(&title.folded, title.grammar),
        title.grammar,
    );
    let (GuideLeague::Competition(league), suffix) = directory::title_league(unmarked)? else {
        return None;
    };
    (league.matchup.guide_candidate_suffixes.contains(&suffix)
        && LeagueHint::for_category(&title.context).accepts(league.key)
        && [
            directory::gender(title.raw, &title.folded),
            directory::gender(title.category, &title.context),
        ]
        .into_iter()
        .flatten()
        .all(|gender| gender.allows_league(league.key)))
    .then_some(league.key)
}

fn subtitle_matchup(raw: &str, grammar: &'static GuideGrammar) -> Matchup {
    // Use the listing dialect without inheriting its category as subtitle evidence.
    Matchup::from_folded(raw, directory::fold_matchup(raw, grammar), "", "", grammar)
}

struct Matchup {
    grammar: &'static GuideGrammar,
    folded_title: String,
    title_gender: Option<directory::Gender>,
    category_gender: Option<directory::Gender>,
    category: String,
    bodies: Vec<String>,
    league: LeagueHint,
    title_league: Option<GuideLeague>,
    sports_listing: bool,
}

impl Matchup {
    fn from_folded(
        title: &str,
        folded_title: String,
        category: &str,
        context: &str,
        grammar: &'static GuideGrammar,
    ) -> Self {
        let unmarked = directory::strip_new_league_prefix(
            directory::strip_title_markers(&folded_title, grammar),
            grammar,
        );
        let title_league = directory::title_league(unmarked).map(|(league, _)| league);
        let league = LeagueHint::from_title_and_category(title_league, unmarked, context);
        let sports_listing = league != LeagueHint::Unspecified
            || grammar.generic_sports_categories.contains(&context);
        let bodies = title
            .split(['•', '∙', '·'])
            .map(|segment| {
                let folded = directory::fold_matchup(segment, grammar);
                let trimmed = directory::strip_new_league_prefix(
                    directory::strip_title_markers(&folded, grammar),
                    grammar,
                );
                if let Some((_, body)) = directory::title_league(trimmed) {
                    return body.to_owned();
                }
                if let Some((_, body)) = segment.split_once(':') {
                    let body = directory::fold_matchup(body, grammar);
                    if grammar.separators.iter().any(|sep| body.contains(sep.text)) {
                        return body;
                    }
                }
                directory::fold_matchup(&segment.replace(" : ", " vs "), grammar)
            })
            .collect();
        Self {
            grammar,
            title_gender: directory::gender(title, &folded_title),
            category_gender: directory::gender(category, context),
            category: context.to_owned(),
            folded_title,
            bodies,
            league,
            sports_listing,
            title_league,
        }
    }

    fn has_explicit_conflict(&self, station: Option<directory::Gender>) -> bool {
        let mut cues = self.gender_cues(station);
        if let Some(first) = cues.next()
            && (first == directory::Gender::Conflict || cues.any(|cue| cue != first))
        {
            return true;
        }
        match self.league {
            LeagueHint::Conflict => true,
            LeagueHint::League(GuideLeague::Competition(entry)) => !self.allows(entry.key, station),
            _ => false,
        }
    }

    fn allows(&self, key: &str, station: Option<directory::Gender>) -> bool {
        self.league.accepts(key)
            && self.gender_cues(station).all(|cue| cue.allows_league(key))
            && !directory::excludes_competition(
                key,
                &self.folded_title,
                &self.category,
                self.grammar,
            )
    }

    fn allows_with(
        &self,
        subtitle: Option<&Self>,
        key: &str,
        station: Option<directory::Gender>,
    ) -> bool {
        self.allows(key, station) && subtitle.is_none_or(|subtitle| subtitle.allows(key, station))
    }

    fn gender_cues(
        &self,
        station: Option<directory::Gender>,
    ) -> impl Iterator<Item = directory::Gender> + use<> {
        [self.title_gender, self.category_gender, station]
            .into_iter()
            .flatten()
    }

    fn genders_agree(&self, subtitle: &Self, station: Option<directory::Gender>) -> bool {
        let mut cues = self.gender_cues(station).chain(subtitle.gender_cues(None));
        cues.next().is_none_or(|first| cues.all(|cue| cue == first))
    }

    fn competition(&self) -> Option<&'static str> {
        match self.league {
            LeagueHint::League(GuideLeague::Competition(league)) => Some(league.key),
            _ => None,
        }
    }

    fn description_scope(&self) -> Option<&'static str> {
        let scope = self.competition()?;
        match self.title_league {
            Some(GuideLeague::Competition(league))
                if league.key == scope && self.pairs().next().is_none() =>
            {
                Some(scope)
            }
            _ => None,
        }
    }

    fn venue_pair(&self) -> Option<[&str; 2]> {
        let [body] = self.bodies.as_slice() else {
            return None;
        };
        let body = directory::strip_title_markers(body, self.grammar);
        let mut pairs = self.grammar.separators.iter().filter_map(|separator| {
            let (left, right) = body.split_once(separator.text)?;
            Some((separator.venue_order, left, right))
        });
        let (order, left, right) = pairs.next()?;
        (pairs.next().is_none() && !left.is_empty() && !right.is_empty())
            .then_some(order?.away_home(left, right))
    }

    fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bodies.iter().flat_map(|body| {
            let body = directory::strip_title_markers(body, self.grammar);
            self.grammar
                .separators
                .iter()
                .filter_map(move |separator| body.split_once(separator.text))
                .filter(|(left, right)| !left.is_empty() && !right.is_empty())
        })
    }
}

fn has_explicit_matchup_separator(text: &str, grammar: &GuideGrammar) -> bool {
    if text.split_whitespace().any(|word| {
        grammar
            .explicit_separator_words
            .iter()
            .any(|token| word.eq_ignore_ascii_case(token))
    }) {
        return true;
    }
    // An at-sign between names can assert a matchup. A clock tail such
    // as "@ 17:47 UTC" is programme metadata.
    text.split_once('@')
        .is_some_and(|(left, right)| venue_pair_words(left, right))
}

fn venue_pair_words(left: &str, right: &str) -> bool {
    let mut words = right.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let is_date = first.as_bytes().get(..3).is_some_and(|prefix| {
        month
            .iter()
            .any(|name| prefix.eq_ignore_ascii_case(name.as_bytes()))
    }) && words
        .next()
        .is_some_and(|day| day.as_bytes().first().is_some_and(u8::is_ascii_digit));
    left.chars().any(char::is_alphabetic)
        && first.chars().next().is_some_and(char::is_alphabetic)
        && !is_date
        && !["kickoff", "tipoff", "noon", "midnight"]
            .iter()
            .any(|time| first.eq_ignore_ascii_case(time))
}

fn subtitle_team<'a, 'b>(
    side: &'a str,
    grammar: &GuideGrammar,
    mut weak: impl Iterator<Item = &'b str>,
) -> Option<&'a str> {
    // Preserve the actual team words when removing listing decorations.
    let metadata = |word: &str| grammar.subtitle_decorations.contains(&word);
    let trim_end = |mut remaining: &'a str| {
        while let Some((rest, word)) = remaining.rsplit_once(' ')
            && metadata(word)
        {
            remaining = rest;
        }
        remaining
    };
    let mut unprefixed = side;
    while let Some((word, rest)) = unprefixed.split_once(' ')
        && (metadata(word)
            || word
                .parse::<u8>()
                .is_ok_and(|rank| (1..=grammar.subtitle_rank_limit).contains(&rank)))
    {
        unprefixed = rest;
    }
    // Measure each trimmable boundary on the original side. A weak alias
    // can include metadata on one edge, so either trim order can miss it.
    let removable_prefix = &side[..side.len() - unprefixed.len()];
    let suffix_start = trim_end(side).len();
    let blocked = weak.any(|alias| {
        let earliest = suffix_start.saturating_sub(alias.len());
        std::iter::once(0)
            .chain(removable_prefix.match_indices(' ').map(|(at, _)| at + 1))
            .filter(|start| *start >= earliest)
            .any(|start| {
                side[start..]
                    .strip_prefix(alias)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            })
    });
    (!blocked).then(|| trim_end(unprefixed))
}

fn has_matchup_delimiter(title: &str, grammar: &GuideGrammar) -> bool {
    title.contains(grammar.raw_delimiters)
        || title.split_whitespace().any(|word| {
            grammar
                .delimiter_words
                .iter()
                .any(|separator| word.eq_ignore_ascii_case(separator))
        })
}

fn name_variants(raw: &str, league_key: &str) -> Vec<String> {
    let mut names = Vec::with_capacity(4);
    let profile = matchup_for(league_key);
    let decorations = profile.names;
    let unqualified = without_qualifier(raw, profile.grammar.qualifier_length);
    for source in std::iter::once(raw).chain(unqualified.as_deref()) {
        let name = iptv_search::fold(source);
        if name.is_empty() {
            continue;
        }
        let words: Vec<_> = name.split_whitespace().collect();
        if decorations.expand_state
            && words
                .iter()
                .skip(1)
                .any(|word| matches!(*word, "st" | "state"))
        {
            let alternative = words
                .iter()
                .enumerate()
                .map(|(index, &word)| match (index, word) {
                    (1.., "st") => "state",
                    (1.., "state") => "st",
                    _ => word,
                })
                .collect::<Vec<_>>()
                .join(" ");
            names.push(alternative);
        }
        if !decorations.club_affixes.is_empty() {
            let club = |word: &str| decorations.club_affixes.contains(&word);
            let first = words.iter().position(|word| !club(word));
            let last = words.iter().rposition(|word| !club(word));
            if let Some((first, last)) = first.zip(last) {
                names.push(words[first..=last].join(" "));
            }
        }
        if let Some((base, suffix)) = name.rsplit_once(' ')
            && decorations.state_suffixes.contains(&suffix)
        {
            names.push(base.to_owned());
        }
        names.push(name);
    }
    names
}

fn without_qualifier(name: &str, max_length: usize) -> Option<String> {
    let (index, open) = name.char_indices().find(|&(_, c)| matches!(c, '(' | '['))?;
    let close = if open == '(' { ')' } else { ']' };
    let (before, after_open) = name.split_at(index);
    let (qualifier, tail) = after_open[1..].split_once(close)?;
    // The schedule uses short state and regional abbreviations within names.
    if qualifier.len() <= max_length
        && !qualifier.is_empty()
        && qualifier.bytes().all(|byte| byte.is_ascii_uppercase())
    {
        return Some(format!("{} {}", before.trim_end(), tail.trim_start()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::{Event, EventKey, FixtureRef, Interval, LeagueKey, Team, TeamKey};

    const KICKOFF: i64 = 9_000;

    #[test]
    fn weak_aliases_only_block_matching_league_scopes() {
        let nba = fixture("basketball", "nba", ["Briar Harbor Glimmers", "Lake City"]);
        let nfl = fixture("football", "nfl", ["Harbor", "High Plains"]);
        let retrieval = Retrieval::new([&nba, &nfl]);
        let missed: Vec<_> = [
            (
                "NFL: Harbor vs High Plains",
                Some("HD Harbor vs High Plains"),
            ),
            ("NFL: #5 HD Harbor vs High Plains", None),
        ]
        .into_iter()
        .filter(|(title, subtitle)| {
            !matches!(
                retrieval.find(title, *subtitle, "", "Generated Arena", None, KICKOFF),
                Match::Unique(record, NameEvidence::Title) if record.event.key == nfl.event.key
            )
        })
        .collect();
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[test]
    fn roster_alias_ownership_includes_fixture_name_variants() {
        use iptv_core::sports::leagues::{TeamKeyNamespace, TeamRoster};

        let roster = TeamRoster {
            tsv: "a\tGenerated Brook (FL) Owls\tGBO\towls\n\
                  b\tGenerated Brook (OH) Kites\tGBK\tkites",
            namespace: TeamKeyNamespace::LocalSlug,
            season: None,
            expected_teams: 2,
            ambiguous_names: &[],
            legacy_guide_dismissals: false,
        };
        let owners = directory::alias_owners("ncaaf", roster.active_entries(), |name| {
            name_variants(name, "ncaaf")
        });
        assert_eq!(owners.get("generated brook"), Some(&None));
        assert_eq!(owners.get("generated brook fl"), Some(&Some("a")));
        assert_eq!(owners.get("generated brook owls"), Some(&Some("a")));
    }

    fn fixture(key: &str, league: &str, teams: [&str; 2]) -> FixtureRecord {
        FixtureRecord {
            identity: FixtureRef {
                provider: "generated".into(),
                sport: "generated".into(),
                league: league.into(),
                event: key.into(),
            },
            event: Event {
                key: EventKey(key.into()),
                league: LeagueKey(league.into()),
                participants: teams
                    .map(|name| Team {
                        key: TeamKey(format!("{league}:{}", iptv_search::fold(name))),
                        name: name.into(),
                        initials: String::new(),
                        short_name: None,
                    })
                    .into(),
                interval: Interval::new(KICKOFF, KICKOFF + 3_600),
                status: EventStatus::Scheduled,
                scores: None,
            },
            matchup_names: Vec::new(),
            matchup_abbreviations: Vec::new(),
            event_label: None,
            roles: Vec::new(),
            season: None,
            edition: None,
            broadcasts: Vec::new(),
            logos: Vec::new(),
            directory_logos: Vec::new(),
            completed_at: None,
        }
    }

    #[test]
    fn delayed_listing_uses_the_fixture_order_without_authorizing_the_airing() {
        let league = "premier-league";
        let title = "Premier League: Calderby Rovers v Thornwick United +1";
        let mut record = fixture("game", league, ["Thornwick United", "Calderby Rovers"]);
        record.roles = vec![Role::Home, Role::Away];
        let start = KICKOFF + 3_600;
        let lookup = Retrieval::new([&record]);
        assert!(!matches!(
            lookup.find(title, None, league, "", None, start),
            Match::Unique(..)
        ));
        let delayed = lookup
            .delayed_display(title, None, league, "", league, start)
            .unwrap();
        let pair = delayed.matchup().display_pair().unwrap();
        assert_eq!(
            pair.map(|side| side.team.name.as_str()),
            ["Thornwick United", "Calderby Rovers"],
        );
        let contradiction = "Premier League: Wrenfield Wanderers v Eastmere Athletic";
        assert!(
            lookup
                .delayed_display(title, Some(contradiction), league, "", league, start)
                .is_none()
        );
        let mut rematch = fixture("rematch", league, ["Calderby Rovers", "Thornwick United"]);
        rematch.roles = vec![Role::Home, Role::Away];
        rematch.event.interval = Interval::new(start, start + 7_200);
        assert!(
            Retrieval::new([&record, &rematch])
                .delayed_display(title, None, league, "", league, start)
                .is_none()
        );
    }

    #[test]
    fn venue_cues_need_a_corroborating_order_and_known_roles() {
        use iptv_core::sports::profile::MatchSeparator;

        const VENUE_GUIDE: GuideGrammar = GuideGrammar {
            separators: &[
                MatchSeparator {
                    text: " hosts ",
                    venue_order: Some(MatchupOrder::HomeFirst),
                },
                MatchSeparator {
                    text: " vs ",
                    venue_order: None,
                },
            ],
            delimiter_words: &["hosts", "vs"],
            explicit_separator_words: &["hosts", "vs"],
            corroborated_venue: true,
            ..COMPATIBILITY_GRAMMAR
        };
        let mut first = fixture("generated-primary", "nba", ["Windmere", "Cinder Bay"]);
        first.roles = vec![Role::Away, Role::Home];
        let mut reverse = fixture("generated-reverse", "nba", ["Cinder Bay", "Windmere"]);
        reverse.roles = vec![Role::Away, Role::Home];
        let mut unspecified = reverse.clone();
        unspecified.roles = vec![Role::Unspecified, Role::Unspecified];
        let dialect = |key: &str| {
            if key == "nba" {
                &VENUE_GUIDE
            } else {
                &COMPATIBILITY_GRAMMAR
            }
        };
        let retrieval = Retrieval {
            grammar_for: dialect,
            ..Retrieval::new([&first, &reverse])
        };

        let title = "Live Cinder Bay hosts Windmere";
        let agrees = "Cinder Bay HOSTS Windmere";
        let contradicts = "Windmere hosts Cinder Bay";
        assert!(retrieval.may_retain(title, None, "NBA", None, KICKOFF));
        assert!(retrieval.needs_description("Cinder Bay hosts Challenger", None, "NBA", KICKOFF));
        assert!(!retrieval.needs_description(
            "Cinder Bay hosts Challenger",
            Some(agrees),
            "NBA",
            KICKOFF,
        ));
        for records in [vec![&first], vec![&first, &reverse]] {
            let retrieval = Retrieval {
                grammar_for: dialect,
                ..Retrieval::new(records)
            };
            assert!(matches!(
                retrieval.find(title, Some(agrees), "NBA", "", None, KICKOFF),
                Match::Unique(game, _) if game.event.key == first.event.key
            ));
            assert!(matches!(
                retrieval.find(title, Some(contradicts), "NBA", "", None, KICKOFF),
                Match::Abstain
            ));
        }
        for (title, subtitle) in [
            (title, None),
            (title, Some("Windmere vs Cinder Bay")),
            ("Windmere vs Cinder Bay", Some(agrees)),
            (title, Some("NHL: Cinder Bay hosts Windmere")),
        ] {
            assert!(matches!(
                retrieval.find(title, subtitle, "NBA", "", None, KICKOFF),
                Match::Abstain
            ));
        }
        for records in [vec![&reverse], vec![&first, &unspecified]] {
            let retrieval = Retrieval {
                grammar_for: dialect,
                ..Retrieval::new(records)
            };
            assert!(matches!(
                retrieval.find(title, Some(agrees), "NBA", "", None, KICKOFF),
                Match::Abstain
            ));
        }
        let shipped = Retrieval::new([&first, &reverse]);
        assert!(matches!(
            shipped.find(
                "NBA: Windmere at Cinder Bay",
                Some("Windmere @ Cinder Bay"),
                "",
                "",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
    }

    #[test]
    fn guide_only_matchups_abstain_on_conflicting_subtitles() {
        let unrelated = fixture("generated-unrelated", "nhl", ["Windmere", "Cinder Bay"]);
        let title = "NBA: Northport vs Lake City";
        for retrieval in [Retrieval::new([]), Retrieval::new([&unrelated])] {
            for subtitle in [
                "NHL: Northport at Lake City",
                "Northport vs Cinder Bay",
                "Bayview at Lake City",
                "NHL",
                "(W)",
            ] {
                assert!(
                    matches!(
                        retrieval.find(title, Some(subtitle), "", "", None, KICKOFF),
                        Match::Abstain
                    ),
                    "{subtitle}"
                );
            }
            for subtitle in [
                "Northport at Lake City",
                "LC at NP",
                "Coverage at the arena",
                "Game 1 - Main Feed",
                "Main Feed @ 17:47 UTC",
                "Main Feed @ Mar 17 17:47 UTC",
            ] {
                assert!(
                    matches!(
                        retrieval.find(title, Some(subtitle), "", "", None, KICKOFF),
                        Match::Unknown
                    ),
                    "{subtitle}"
                );
            }
        }
    }

    #[test]
    fn guide_only_agreement_ignores_fixtures_from_another_competition() {
        let college = fixture("generated-college", "ncaab", ["Northport", "Lake City"]);
        let retrieval = Retrieval::new([&college]);
        assert!(matches!(
            retrieval.find(
                "NFL: NP at LC",
                Some("Northport at Lake City"),
                "",
                "",
                None,
                KICKOFF,
            ),
            Match::Unknown
        ));
        assert!(matches!(
            retrieval.find(
                "Soccer: Northport at Lake City",
                Some("NHL: Northport at Lake City"),
                "",
                "",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
    }

    #[test]
    fn subtitle_commentary_preserves_a_match_and_shared_city_cannot_corroborate_it() {
        let mut game = fixture("generated-nba", "nba", ["Northport Badgers", "Lake City"]);
        game.matchup_names = vec![vec!["Northport".into()], Vec::new()];
        let retrieval = Retrieval::new([&game]);
        let title = "NBA: Northport Badgers at Lake City";
        assert!(matches!(
            retrieval.find(title, Some("Game 7 at Lake City"), "", "", None, KICKOFF),
            Match::Unique(_, NameEvidence::Title)
        ));
        for subtitle in [
            "Northport Swans at Lake City",
            "Mossbridge Swans @ Fableport Cranes",
            "Windmere v Cinder Bay",
        ] {
            assert!(
                matches!(
                    retrieval.find(title, Some(subtitle), "", "", None, KICKOFF),
                    Match::Abstain
                ),
                "{subtitle}"
            );
        }
        assert!(matches!(
            retrieval.find(
                "NBA: Northport Swans at Lake City",
                Some("Northport Badgers at Lake City"),
                "",
                "",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
    }

    #[test]
    fn descriptions_need_title_or_sport_evidence_and_distinctive_names() {
        let mut game = fixture("generated-pair", "ncaab", ["Copperville", "Brine County"]);
        // Abbreviations can also appear in the provider's short name field.
        game.matchup_abbreviations = vec![
            vec!["CAR".into(), "CPRV".into()],
            vec!["TEN".into(), "BRNE".into()],
        ];
        game.matchup_names = game.matchup_abbreviations.clone();
        let search = Retrieval::new([&game]);
        let show = "Auto Show - Live Coverage";
        let actual_names = "Copperville meets Brine County.";
        assert!(!search.needs_description(show, None, "", KICKOFF));
        assert!(matches!(
            search.find(show, None, "", "", Some(actual_names), KICKOFF),
            Match::Unknown
        ));
        // Even in a Sports category, free text with only codes is too weak.
        for description in [
            "Ten new car models debut.",
            "CPRV and BRNE appear in this catalogue.",
        ] {
            assert!(matches!(
                search.find(show, None, "Sports", "", Some(description), KICKOFF),
                Match::Unknown
            ));
        }
        assert!(matches!(
            search.find("CPRV vs BRNE", None, "", "", None, KICKOFF),
            Match::Unique(_, NameEvidence::Title)
        ));
        for (title, category) in [
            ("Regional Match - Main Court", "Sports"),
            ("Copperville vs Visitor", ""),
        ] {
            assert!(search.needs_description(title, None, category, KICKOFF));
            assert!(!search.needs_description(title, None, category, KICKOFF + 5_401));
            assert!(matches!(
                search.find(title, None, category, "", Some(actual_names), KICKOFF),
                Match::Unique(_, NameEvidence::Description)
            ));
        }
        assert!(!search.needs_description("Copperville vs Brine County", None, "", KICKOFF));
        let oversized = format!("{actual_names}{}", "x".repeat(MAX_DESCRIPTION_BYTES));
        assert!(matches!(
            search.find(
                "Copperville vs Visitor",
                None,
                "",
                "",
                Some(&oversized),
                KICKOFF
            ),
            Match::Unknown
        ));
    }

    #[test]
    fn ranked_title_sides_accept_short_team_names() {
        for (name, opponent, abbreviation, title) in [
            (
                "Duke",
                "North Carolina",
                "DUKE",
                "#1 Duke vs North Carolina",
            ),
            ("Iowa", "Ohio State", "IOWA", "No. 4 Iowa vs Ohio State"),
            ("LSU", "Alabama", "LSU", "#10 LSU vs Alabama"),
        ] {
            let mut game = fixture("generated-ranked-game", "ncaab", [name, opponent]);
            game.matchup_abbreviations = vec![vec![abbreviation.into()], Vec::new()];
            let search = Retrieval::new([&game]);
            assert!(matches!(
                search.find(title, None, "", "", None, KICKOFF),
                Match::Unique(record, NameEvidence::Title) if record.identity == game.identity
            ));
        }
    }

    #[test]
    fn generic_sport_categories_allow_competitions_but_conflicts_abstain() {
        let soccer = fixture(
            "generated-soccer",
            "premier-league",
            ["Northport", "Lake City"],
        );
        let basketball = fixture("generated-basketball", "nba", ["Northport", "Lake City"]);
        let search = Retrieval::new([&soccer, &basketball]);
        let title = "Northport vs Lake City";
        assert!(matches!(
            search.find(title, None, "Soccer", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == soccer.event.key
        ));
        assert!(matches!(
            search.find("Soccer: Northport vs Lake City", None, "Premier League", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == soccer.event.key
        ));
        assert!(matches!(
            search.find("Premier League: Northport vs Lake City", None, "Football", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == soccer.event.key
        ));
        assert!(matches!(
            search.find("NBA - Northport vs Lake City", None, "Basketball", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == basketball.event.key
        ));
        for search in [search, Retrieval::new([])] {
            assert!(matches!(
                search.find(
                    "NBA - Northport vs Lake City",
                    None,
                    "NHL",
                    "",
                    None,
                    KICKOFF
                ),
                Match::Abstain
            ));
            assert!(!search.needs_description(
                "NBA - Northport vs Visitor",
                None,
                "Soccer",
                KICKOFF
            ));
        }
    }

    #[test]
    fn college_basketball_scope_agrees_across_guide_fields() {
        let women = fixture("generated-women", "ncaawb", ["Northport", "Lake City"]);
        let men = fixture("generated-men", "ncaab", ["Northport", "Lake City"]);
        let pro = fixture("generated-pro", "nba", ["Northport", "Lake City"]);
        assert!(matches!(
            Retrieval::new([&women]).find(
                "Northport at Lake City",
                None,
                "",
                "US: NCAAB 4",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
        assert!(matches!(
            Retrieval::new([&pro]).find(
                "Northport at Lake City",
                None,
                "",
                "NCAAB 4 (M)",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
        assert!(matches!(
            Retrieval::new([&women]).find(
                "New: NCAAB: Northport at Lake City",
                None,
                "Sports",
                "",
                None,
                KICKOFF,
            ),
            Match::Abstain
        ));
        let search = Retrieval::new([&women, &men, &pro]);
        assert!(matches!(
            search.find(
                "NCAAM: #7 Northport vs #19 Lake City",
                Some("Northport vs Lake City"), "", "", None, KICKOFF,
            ),
            Match::Unique(record, NameEvidence::Title) if record.event.key == men.event.key
        ));
        assert!(matches!(
            search.find(
                "NCAAM", Some("Northport v. Lake City"), "", "", None, KICKOFF,
            ),
            Match::Unique(record, NameEvidence::Subtitle) if record.event.key == men.event.key
        ));
        let pair = "Northport at Lake City";
        for subtitle in ["(F)", "Women's College Basketball"] {
            assert!(matches!(
                search.find("NCAAB: Northport at Lake City", Some(subtitle), "", "", None, KICKOFF),
                Match::Unique(record, NameEvidence::Title) if record.event.key == women.event.key
            ));
            assert!(matches!(
                Retrieval::new([&men]).find(
                    "NCAAB: Northport at Lake City",
                    Some(subtitle),
                    "",
                    "",
                    None,
                    KICKOFF,
                ),
                Match::Abstain
            ));
        }
        assert!(matches!(
            search.find("NCAAB", Some("Northport at Lake City (F)"), "Basketball", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Subtitle) if record.event.key == women.event.key
        ));
        assert!(matches!(
            search.find(pair, None, "NCAAB", "Generated WBB", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == women.event.key
        ));
        for (title, sub_title, category) in [
            ("NCAAB: Northport at Lake City", None, "NBA"),
            ("NCAAB: Northport at Lake City (M)", Some("Soccer"), ""),
            ("Soccer: Northport at Lake City", Some("Basketball"), ""),
            ("NCAAM: Northport at Lake City", None, "NCAAW"),
            ("NCAAB: Northport at Lake City (F)", None, "NCAAM"),
            (
                "NCAAB: Northport at Lake City (M)",
                Some("Northport at Lake City (F)"),
                "",
            ),
        ] {
            assert!(
                matches!(
                    search.find(title, sub_title, category, "", None, KICKOFF),
                    Match::Abstain
                ),
                "{title} / {sub_title:?} / {category}"
            );
        }
    }

    #[test]
    fn gender_cues_exclude_every_incompatible_competition() {
        let soccer = fixture(
            "generated-soccer",
            "premier-league",
            ["Northport", "Lake City"],
        );
        let women = fixture("generated-women", "ncaawb", ["Northport", "Lake City"]);
        let search = Retrieval::new([&soccer]);
        for (title, category, station) in [
            ("Northport Women vs Lake City", "Soccer", ""),
            ("Northport (W) vs Lake City", "Soccer", ""),
            ("Northport vs Lake City", "Soccer", "Generated WBB"),
            ("Northport Lady Club vs Lake City", "Soccer", ""),
        ] {
            assert!(matches!(
                search.find(title, None, category, station, None, KICKOFF),
                Match::Abstain
            ));
        }
        let empty = Retrieval::new([]);
        for (title, category, station) in [
            ("NBA: Northport vs Lake City", "WBB", ""),
            ("NBA - Northport (W) vs Lake City", "", ""),
            ("NBA: Northport vs Lake City", "", "Generated WBB"),
        ] {
            assert!(matches!(
                empty.find(title, None, category, station, None, KICKOFF),
                Match::Abstain
            ));
        }
        let search = Retrieval::new([&soccer, &women]);
        assert!(matches!(
            search.find("Northport (W) vs Lake City", None, "", "", None, KICKOFF),
            Match::Unique(record, NameEvidence::Title) if record.event.key == women.event.key
        ));
    }
}
