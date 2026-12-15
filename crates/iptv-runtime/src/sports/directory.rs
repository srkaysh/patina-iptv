//! Guide and fixture identities from versioned league rosters.
use iptv_core::sports::leagues::EmptyRows;
use iptv_core::sports::{
    AiringKind, Interval, LeagueKey, Team, TeamKey,
    leagues::{LEAGUES, League, TeamEntry, TeamKeyNamespace, league, matchup_for},
    profile::{COMPATIBILITY_GRAMMAR, GuideGrammar, GuideLeagueScope},
};
use iptv_epg::Broadcast;
use std::collections::BTreeMap;

pub(super) const OTHER: &str = "other-sports";

fn ambiguous_names(league: &League) -> &'static [&'static str] {
    league.roster.map_or(&[], |roster| roster.ambiguous_names)
}

/// Stable grid extents keep changes to a broadcast's actual finish out of cell geometry.
pub(super) fn nominal_interval(league_key: &LeagueKey, kickoff: i64) -> Option<Interval> {
    let minutes = league(&league_key.0).map_or(120, |league| league.typical_minutes);
    Interval::new(kickoff, kickoff.checked_add(minutes * 60)?)
}

#[cfg(any(test, feature = "test-support"))]
mod synthetic {
    use super::{League, TeamEntry};

    macro_rules! team {
        ($key:literal, $name:literal, $initials:literal) => {
            team!($key, $name, $initials, "")
        };
        ($key:literal, $name:literal, $initials:literal, $aliases:literal) => {
            TeamEntry {
                key: $key,
                name: $name,
                initials: $initials,
                aliases: $aliases,
                group: None,
                subgroup: None,
                first_season: None,
                last_season: None,
            }
        };
    }

    const SYNTHETIC_NBA_TEAMS: &[TeamEntry] = &[
        team!("northport", "Northport", "NP"),
        team!("lake-city", "Lake City", "LC"),
        team!("bayview", "Bayview", "BV"),
        team!("red-valley", "Red Valley", "RV"),
        team!("east-bay", "East Bay", "EB"),
        team!("milltown", "Milltown", "MT"),
        team!("summit", "Summit", "SU"),
        TeamEntry {
            aliases: "glimmers|briar harbor|hd harbor",
            ..team!("briar-glimmers", "Briar Harbor Glimmers", "BHG")
        },
        TeamEntry {
            aliases: "sunweavers|briar harbor|hd harbor",
            ..team!("briar-sunweavers", "Briar Harbor Sunweavers", "BHS")
        },
    ];

    const SYNTHETIC_NFL_TEAMS: &[TeamEntry] = &[
        team!("ridgefield", "Ridgefield", "RF"),
        team!("high-plains", "High Plains", "HP"),
        team!("northport", "Northport", "NP"),
        team!("lake-city", "Lake City", "LC"),
        team!("new-harbor", "New Harbor", "NH"),
    ];

    const SYNTHETIC_MLB_TEAMS: &[TeamEntry] = &[
        team!("copper-coast", "Copper Coast", "CC"),
        team!("pine-island", "Pine Island", "PI"),
    ];

    const SYNTHETIC_PREMIER_LEAGUE_TEAMS: &[TeamEntry] = &[
        TeamEntry {
            aliases: "quillhaven utd",
            ..team!("990001", "Quillhaven United", "QHU")
        },
        TeamEntry {
            aliases: "mossgate",
            ..team!("990002", "Mossgate City", "MGC")
        },
        team!(
            "991001",
            "Thornwick United",
            "THU",
            "thornwick utd|thorn utd"
        ),
        team!("thornwick-city", "Thornwick City", "THC", "thorn city"),
        team!("991003", "West Halden United", "WHU", "west halden"),
        team!("northaven-city", "Northaven City", "NOR", "northaven"),
        team!("991005", "Calderby Rovers", "CAL", "calderby"),
        team!("eastmere-athletic", "Eastmere Athletic", "EAS", "eastmere"),
        team!("wrenfield-wanderers", "Wrenfield Wanderers", "WRE", "wrens"),
        team!("dunmoor-forest", "Dunmoor Forest", "DUN", "d moor forest"),
        team!(
            "fenwick-holme-albion",
            "Fenwick & Holme Albion",
            "FHA",
            "fenwick"
        ),
        team!("saltmarsh-town", "Saltmarsh Town", "SAL", "saltmarsh"),
        team!("kestrel-park-rangers", "Kestrel Park Rangers", "KPR"),
        team!("abbotsleigh", "Abbotsleigh", "ABB"),
        team!(
            "saint-aldwyn-s-international-athletic",
            "Saint Aldwyn's International Athletic",
            "SAA"
        ),
        team!(
            "saint-aldwyn-s-international-rovers",
            "Saint Aldwyn's International Rovers",
            "SAR"
        ),
        team!("riverhall-borough", "Riverhall Borough", "RIV"),
        team!("barrowfen-mariners", "Barrowfen Mariners", "BAR"),
        team!(
            "castleford-heath-borough",
            "Castleford Heath Borough",
            "CAS"
        ),
        team!("lantern-vale-wanderers", "Lantern Vale Wanderers", "LAN"),
        team!("waterside-victoria", "Waterside Victoria", "WAT"),
        team!("mewbridge-albion", "Mewbridge Albion", "MEW"),
    ];

    const SYNTHETIC_NCAAF_TEAMS: &[TeamEntry] = &[
        team!(
            "990001",
            "Briarport (Coast) Glimmers",
            "BCG",
            "briarport coast"
        ),
        team!(
            "990002",
            "Briarport (Vale) Thrumwings",
            "BVT",
            "briarport vale"
        ),
        team!(
            "990003",
            "Quillgate State Rimebirds",
            "QSR",
            "quillgate state|quillgate st"
        ),
        team!("990004", "Quillgate Sunweavers", "QSU"),
        team!(
            "990005",
            "Driftmere A&M Gales",
            "DMA",
            "driftmere a and m|driftmere am"
        ),
        team!(
            "990006",
            "Fablewick A&M Lanterns",
            "FWA",
            "fablewick a and m|fablewick am"
        ),
        team!(
            "990007",
            "Thistlewick Glimmers",
            "TWG",
            "thistlewick|thistlewick university"
        ),
        team!(
            "990008",
            "Rimebrook Thrumwings",
            "RBT",
            "rimebrook|rimebrook university"
        ),
        team!("990010", "Emberwick Blazes", "EWB", "emberwick"),
        team!(
            "990011",
            "Emberwick State Gliders",
            "ESG",
            "emberwick state|emberwick st"
        ),
    ];

    pub(super) fn teams(league: &League) -> &'static [TeamEntry] {
        match league.key {
            "nba" => SYNTHETIC_NBA_TEAMS,
            "nfl" => SYNTHETIC_NFL_TEAMS,
            "mlb" => SYNTHETIC_MLB_TEAMS,
            "ncaaf" => SYNTHETIC_NCAAF_TEAMS,
            "premier-league" => SYNTHETIC_PREMIER_LEAGUE_TEAMS,
            _ => &[],
        }
    }
}

pub(super) fn teams(league: &League) -> impl Iterator<Item = TeamEntry> {
    let entries = league
        .roster
        .into_iter()
        .flat_map(|roster| roster.active_entries());
    #[cfg(any(test, feature = "test-support"))]
    let entries = entries.chain(synthetic::teams(league).iter().copied());
    entries
}

pub(super) fn exact_names(entry: TeamEntry) -> impl Iterator<Item = &'static str> {
    [entry.name, entry.initials]
        .into_iter()
        .chain(entry.aliases.split('|').filter(|alias| !alias.is_empty()))
}

fn team_value(league: &League, entry: TeamEntry) -> Team {
    let namespace = league
        .roster
        .map_or(TeamKeyNamespace::LocalSlug, |roster| roster.namespace);
    Team {
        key: namespace.key(league.key, entry.key),
        name: entry.name.to_owned(),
        initials: entry.initials.to_owned(),
        short_name: entry
            .name
            .match_indices(' ')
            .map(|(space, _)| &entry.name[space + 1..])
            .find(|suffix| {
                let folded = iptv_search::fold(suffix);
                entry.aliases.split('|').any(|alias| alias == folded)
            })
            .map(str::to_owned),
    }
}

struct FoldedNames {
    full: String,
    initials: String,
    aliases: &'static str,
}

impl FoldedNames {
    fn new(entry: TeamEntry) -> Self {
        Self {
            full: iptv_search::fold(entry.name),
            initials: iptv_search::fold(entry.initials),
            aliases: entry.aliases,
        }
    }

    fn aliases(&self) -> impl Iterator<Item = &str> {
        self.aliases.split('|').filter(|alias| !alias.is_empty())
    }

    fn exact(&self) -> impl Iterator<Item = &str> {
        [self.full.as_str(), self.initials.as_str()]
            .into_iter()
            .chain(self.aliases())
    }

    // Providers also send places and mascots separately. Infer them from
    // qualified names to detect conflicts, without admitting them as exact aliases.
    fn fragments(&self) -> impl Iterator<Item = &str> {
        let mascot = self
            .aliases()
            .filter(|alias| {
                self.full
                    .strip_suffix(alias)
                    .is_some_and(|part| part.ends_with(' '))
            })
            .max_by_key(|alias| alias.len())
            .or_else(|| self.full.rsplit_once(' ').map(|(_, last)| last));
        mascot.into_iter().flat_map(|mascot| {
            std::iter::once(self.full.as_str())
                .chain(self.aliases())
                .filter_map(move |name| name.strip_suffix(mascot)?.strip_suffix(' '))
                .chain(std::iter::once(mascot))
        })
    }

    fn all(&self) -> impl Iterator<Item = &str> {
        self.exact().chain(self.fragments())
    }
}

fn exact_entry(scope: &League, name: &str) -> Option<TeamEntry> {
    if ambiguous_names(scope).contains(&name) {
        return None;
    }
    let entry =
        teams(scope).find(|entry| FoldedNames::new(*entry).exact().any(|alias| alias == name))?;
    let shared = teams(scope)
        .filter(|other| other.key != entry.key)
        .any(|other| FoldedNames::new(other).all().any(|alias| alias == name));
    (!shared).then_some(entry)
}

fn team(key: &str, folded_name: &str) -> Option<Team> {
    let scope = league(key)?;
    Some(team_value(scope, exact_entry(scope, folded_name)?))
}

/// Roster candidates for a league whose schedule policy can show empty rows.
pub fn listed_teams(league_key: &LeagueKey, empty_rows: EmptyRows) -> Vec<Team> {
    if empty_rows == EmptyRows::ScheduledTeams {
        return Vec::new();
    }
    let Some(league) = league(&league_key.0) else {
        return Vec::new();
    };
    #[cfg(any(test, feature = "test-support"))]
    let entries = synthetic::teams(league).iter().copied();
    #[cfg(not(any(test, feature = "test-support")))]
    let entries = teams(league);
    entries.map(|entry| team_value(league, entry)).collect()
}

/// A league suffix scopes compact XMLTV IDs. Require a unique full roster
/// name, since abbreviations and mascots also occur on unrelated stations.
pub(super) fn team_from_epg_id(id: &str) -> Option<Team> {
    let (name, suffix) = id.trim().rsplit_once('.')?;
    let scope = league(&suffix.to_ascii_lowercase())?;
    let compact = |text: &str| iptv_search::fold(text).replace(' ', "");
    let name = compact(name);
    if name.is_empty() || !scope.supports_exact_team_identity() {
        return None;
    }
    let mut matches = teams(scope).filter(|entry| compact(entry.name) == name);
    let entry = matches.next()?;
    matches.next().is_none().then(|| team_value(scope, entry))
}

pub(super) fn team_from_name(league: &str, name: &str) -> Option<Team> {
    team(league, &iptv_search::fold(name))
}

/// Resolve ESPN labels for a slug roster. Provider-ID rosters already use the
/// saved fixture key, even if a label has changed or the team is out of season.
#[cfg(feature = "native")]
pub(in crate::sports) fn provider_team_from_names(
    league: &League,
    full: &str,
    short: Option<&str>,
) -> Option<Team> {
    if league.roster?.namespace != TeamKeyNamespace::LocalSlug {
        return None;
    }
    let identify =
        |name| exact_entry(league, &iptv_search::fold(name)).map(|entry| team_value(league, entry));
    let full = identify(full);
    let short = short.and_then(identify);
    match (full, short) {
        (Some(full), Some(short)) if full.key != short.key => None,
        (full, short) => full.or(short),
    }
}

pub(super) fn participant_entry(league: &str, participant: &Team) -> Option<TeamEntry> {
    let scope = self::league(league)?;
    let roster = scope.roster?;
    if let Some(id) = roster.namespace.id(league, &participant.key) {
        return teams(scope)
            .find(|entry| entry.key == id)
            .or_else(|| roster.entry_for_key(league, &participant.key));
    }
    // Older observations with slug rosters can carry fixture IDs. Compare
    // their names only within the league carried by the observation.
    let legacy =
        participant.key.league() == Some(league) || !participant.key.0.contains([':', '/']);
    if roster.namespace == TeamKeyNamespace::LocalSlug && legacy {
        return exact_entry(scope, &iptv_search::fold(&participant.name));
    }
    None
}

/// Registry spellings of a participant, looked up by its identity in this league.
pub fn participant_roster_names(
    league: &LeagueKey,
    participant: &Team,
) -> impl Iterator<Item = &'static str> {
    participant_entry(&league.0, participant)
        .into_iter()
        .flat_map(|entry| {
            std::iter::once(entry.name)
                .chain(entry.aliases.split('|').filter(|name| !name.is_empty()))
        })
}

/// Resolve a fixture participant for roster comparisons. Saved keys and
/// provider-ID rosters retain their exact identity through label changes.
pub fn roster_team_key(league: &LeagueKey, participant: &Team) -> Option<TeamKey> {
    let scope = self::league(&league.0)?;
    if TeamKeyNamespace::LocalSlug
        .id(scope.key, &participant.key)
        .is_some()
    {
        return Some(participant.key.clone());
    }
    Some(team_value(scope, participant_entry(scope.key, participant)?).key)
}

/// Resolve a schedule participant to a roster key, preserving unknown identities.
pub fn schedule_team_key(league: &LeagueKey, team: &Team) -> TeamKey {
    roster_team_key(league, team).unwrap_or_else(|| team.key.clone())
}

pub(super) fn matchup_teams(event: &iptv_core::sports::Event) -> Vec<TeamKey> {
    let mut teams: Vec<_> = event
        .participants
        .iter()
        .map(|team| schedule_team_key(&event.league, team))
        .collect();
    teams.sort_unstable();
    teams.dedup();
    teams
}

pub(super) fn provider_roster_id<'a>(league: &str, key: &'a TeamKey) -> Option<&'a str> {
    let namespace = self::league(league)?.roster?.namespace;
    if matches!(namespace, TeamKeyNamespace::ProviderId { .. }) {
        return namespace.id(league, key);
    }
    None
}

// An empty owner means the name cannot identify one team in this roster.
fn record_alias(
    owners: &mut BTreeMap<String, Option<&'static str>>,
    alias: String,
    key: &'static str,
) {
    let owner = owners.entry(alias).or_insert(Some(key));
    if *owner != Some(key) {
        *owner = None;
    }
}

pub(super) fn alias_owners(
    league_key: &str,
    entries: impl IntoIterator<Item = TeamEntry>,
    variants: impl Fn(&str) -> Vec<String>,
) -> BTreeMap<String, Option<&'static str>> {
    let mut owners = BTreeMap::new();
    for entry in entries {
        let names = FoldedNames::new(entry);
        for alias in exact_names(entry)
            .flat_map(&variants)
            .chain(names.fragments().flat_map(&variants))
        {
            record_alias(&mut owners, alias, entry.key);
        }
    }
    owners.extend(
        league(league_key)
            .into_iter()
            .flat_map(ambiguous_names)
            .map(|&name| (name.to_owned(), None)),
    );
    owners
}

fn without_slot_number(body: &str) -> &str {
    body.split_once(' ')
        .filter(|(number, _)| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or(body, |(_, names)| names)
}

/// Exact team names printed on a named event slot, including leagues without local aliases.
pub(super) fn slot_team_names(label: &str) -> Option<[String; 2]> {
    let (title, grammar) = scoped_title(label, "");
    let body = title_league(&title).map_or(title.as_str(), |(_, body)| without_slot_number(body));
    let (left, right) = grammar
        .separators
        .iter()
        .find_map(|separator| body.split_once(separator.text))?;
    let mut names = [left.trim().to_owned(), right.trim().to_owned()];
    if names[0].is_empty() || names[1].is_empty() || names[0] == names[1] {
        return None;
    }
    names.sort_unstable();
    Some(names)
}

pub(super) fn channel_listing(name: &str) -> Option<Listing> {
    let (folded, grammar) = scoped_title(name, "");
    if !grammar
        .separators
        .iter()
        .any(|separator| folded.contains(separator.text))
    {
        return None;
    }
    let known_pair = |title, league| {
        parse(title, league, Broadcast::Unknown).filter(|listing| {
            listing.teams.len() == 2
                && !matches!(listing.kind, AiringKind::Replay | AiringKind::Studio)
        })
    };
    if let Some((label, body)) = title_league(&folded) {
        let GuideLeague::Competition(league) = label else {
            return None;
        };
        if !league.supports_exact_team_identity() {
            return None;
        }
        return known_pair(without_slot_number(body), league.key);
    }
    let mut matches = LEAGUES
        .iter()
        .filter(|league| {
            league.supports_exact_team_identity() && !league.matchup.scoped_roster_aliases
        })
        .filter_map(|league| known_pair(folded.as_str(), league.key));
    let listing = matches.next()?;
    matches.next().is_none().then_some(listing)
}

pub(super) fn alias_words(league_key: &LeagueKey, participants: &[Team]) -> Vec<String> {
    let mut words = iptv_search::tokens(&league_key.0);
    if let Some(league) = league(&league_key.0) {
        for alias in league.matchup.prefixes {
            words.extend(iptv_search::tokens(alias));
        }
    }
    for participant in participants {
        words.extend(iptv_search::tokens(&participant.name));
        words.extend(iptv_search::tokens(&participant.initials));
        if let Some(entry) = participant_entry(&league_key.0, participant) {
            for alias in entry.aliases.split('|').filter(|alias| !alias.is_empty()) {
                words.extend(iptv_search::tokens(alias));
            }
        }
    }
    words
}

pub(super) struct Listing {
    pub league: LeagueKey,
    pub teams: Vec<Team>,
    pub has_venue_order: bool,
    pub kind: AiringKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GuideLeague {
    CollegeBasketball,
    Competition(&'static League),
}

impl GuideLeague {
    pub(super) fn accepts(self, key: &str) -> bool {
        match self {
            Self::CollegeBasketball => {
                college_basketball_competitions().any(|league| league.key == key)
            }
            Self::Competition(league) => league.key == key,
        }
    }

    fn compatible(self, other: Self) -> bool {
        match (self, other) {
            (Self::Competition(league), label) | (label, Self::Competition(league)) => {
                label.accepts(league.key)
            }
            (Self::CollegeBasketball, Self::CollegeBasketball) => true,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::CollegeBasketball => OTHER,
            Self::Competition(league) => league.key,
        }
    }
}

fn college_basketball_competitions() -> impl Iterator<Item = &'static League> {
    LEAGUES.iter().filter(|league| {
        matches!(
            league.matchup.guide_scope,
            GuideLeagueScope::CollegeBasketball { .. }
        )
    })
}

pub(super) fn title_league(title: &str) -> Option<(GuideLeague, &str)> {
    let body = |alias: &str| {
        title.strip_prefix(alias).and_then(|suffix| {
            (suffix.is_empty() || suffix.starts_with(' ')).then(|| suffix.trim())
        })
    };
    // NCAAB is the men's schedule key internally. In a guide it may also
    // label women's games, so the title alone cannot pick a competition.
    COMPATIBILITY_GRAMMAR
        .college_basketball
        .iter()
        .find_map(|alias| body(alias).map(|body| (GuideLeague::CollegeBasketball, body)))
        .or_else(|| {
            LEAGUES.iter().find_map(|league| {
                league.matchup.prefixes.iter().find_map(|alias| {
                    body(alias).map(|body| (GuideLeague::Competition(league), body))
                })
            })
        })
}

pub(super) fn strip_new_league_prefix<'a>(title: &'a str, grammar: &GuideGrammar) -> &'a str {
    strip_leading_word(title, grammar.new)
        .filter(|candidate| title_league(candidate).is_some())
        .unwrap_or(title)
}

pub(super) fn college_basketball_station(station: &str) -> bool {
    COMPATIBILITY_GRAMMAR
        .college_basketball
        .iter()
        .any(|alias| has_phrase(station, alias))
}

pub(super) fn category_league(category: &str) -> Option<GuideLeague> {
    if COMPATIBILITY_GRAMMAR.college_basketball.contains(&category) {
        return Some(GuideLeague::CollegeBasketball);
    }
    LEAGUES
        .iter()
        .find(|league| league.matchup.prefixes.contains(&category))
        .map(GuideLeague::Competition)
}

pub(super) fn has_paused_competition(
    title: &str,
    sub_title: Option<&str>,
    category: &str,
    league_enabled: impl Fn(&str) -> bool,
) -> bool {
    let paused = |label| match label {
        GuideLeague::CollegeBasketball => {
            college_basketball_competitions().all(|league| !league_enabled(league.key))
        }
        // A generic sport label can accompany a specific competition.
        GuideLeague::Competition(league) => {
            league.matchup.guide_scope.generic_sport().is_none() && !league_enabled(league.key)
        }
    };
    let paused_title = |text: &str| {
        let (folded, grammar) = scoped_title(text, "");
        let title = strip_new_league_prefix(strip_title_markers(&folded, grammar), grammar);
        title_league(title).is_some_and(|(label, _)| paused(label))
    };
    paused_title(title)
        || sub_title.is_some_and(paused_title)
        || category_league(&iptv_search::fold(category)).is_some_and(paused)
}

fn league_and_body<'a>(title: &'a str, category: &str) -> Option<(&'static str, &'a str)> {
    let category_league = category_league(category);
    if let Some((title_league, body)) = title_league(title) {
        // A broad sport label may accompany a specific league in either field.
        let qualifies = |generic: &League, competition: &League| {
            generic
                .matchup
                .guide_scope
                .generic_sport()
                .is_some_and(|sport| {
                    competition
                        .espn
                        .is_some_and(|endpoint| endpoint.sport == sport)
                })
        };
        match (title_league, category_league) {
            (GuideLeague::Competition(title), Some(GuideLeague::Competition(category)))
                if qualifies(title, category) =>
            {
                return Some((category.key, body));
            }
            (GuideLeague::Competition(title), Some(GuideLeague::Competition(category)))
                if qualifies(category, title) =>
            {
                return Some((title.key, body));
            }
            _ => {}
        }
        if category_league.is_some_and(|category| !title_league.compatible(category)) {
            return Some((OTHER, title));
        }
        return Some((
            match title_league {
                GuideLeague::CollegeBasketball => category_league.map_or(OTHER, GuideLeague::key),
                GuideLeague::Competition(league) => league.key,
            },
            body,
        ));
    }
    category_league
        .map(|league| (league.key(), title))
        .or_else(|| {
            COMPATIBILITY_GRAMMAR
                .generic_sports_categories
                .contains(&category)
                .then_some((OTHER, title))
        })
}

pub(super) fn excludes_competition(
    key: &str,
    title: &str,
    category: &str,
    grammar: &GuideGrammar,
) -> bool {
    let exclusions = matchup_for(key).competition_exclusions;
    if exclusions.is_empty() {
        return false;
    }
    let title = strip_title_markers(title, grammar);
    let title = strip_leading_word(title, grammar.new).unwrap_or(title);
    let body = title_league(title)
        .map(|(_, body)| body)
        .or_else(|| {
            std::iter::once("football")
                .chain(grammar.generic_sports_categories.iter().copied())
                .chain(grammar.sport_categories.iter().map(|&(label, _)| label))
                .find_map(|prefix| title.strip_prefix(prefix)?.strip_prefix(' '))
        })
        .map(|body| strip_title_markers(body, grammar));
    exclusions.iter().any(|label| {
        std::iter::once(title).chain(body).any(|text| {
            text.strip_prefix(label)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        }) || has_phrase(category, label)
    })
}

pub(super) fn is_sports_listing(title: &str, category: &str) -> bool {
    let title = iptv_search::fold(title);
    let title = strip_title_markers(&title, &COMPATIBILITY_GRAMMAR);
    league_and_body(title, &iptv_search::fold(category)).is_some()
        || strip_leading_word(title, COMPATIBILITY_GRAMMAR.new)
            .is_some_and(|candidate| title_league(candidate).is_some())
}

/// Sport evidence for the guide filter. It does not identify a matchup.
pub(super) fn listing_sports(title: &str, category: &str) -> [Option<&'static str>; 2] {
    fn sport(league: GuideLeague) -> Option<&'static str> {
        match league {
            GuideLeague::CollegeBasketball => Some("basketball"),
            GuideLeague::Competition(league) => match league.matchup.guide_scope {
                GuideLeagueScope::Sport(sport) => Some(sport),
                _ => league.espn.map(|espn| espn.sport),
            },
        }
    }

    fn named(text: &str) -> Option<&'static str> {
        [
            "basketball",
            "soccer",
            "football",
            "baseball",
            "hockey",
            "golf",
            "tennis",
            "racing",
        ]
        .into_iter()
        .find(|name| has_phrase(text, name))
    }

    let title = iptv_search::fold(title);
    let title = strip_title_markers(&title, &COMPATIBILITY_GRAMMAR);
    let title = strip_new_league_prefix(title, &COMPATIBILITY_GRAMMAR);
    let category = iptv_search::fold(category);
    [
        title_league(title)
            .and_then(|(league, _)| sport(league))
            .or_else(|| named(title)),
        category_league(&category)
            .and_then(sport)
            .or_else(|| named(&category)),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Gender {
    Women,
    Men,
    Conflict,
}

pub(super) fn gender(raw: &str, folded: &str) -> Option<Gender> {
    let mut women = false;
    let mut men = false;
    for (open, close) in [('(', ')'), ('[', ']')] {
        for (at, _) in raw.match_indices(open) {
            if let Some((contents, _)) = raw[at + 1..].split_once(close) {
                let marker = contents.trim();
                women |= marker.eq_ignore_ascii_case("w") || marker.eq_ignore_ascii_case("f");
                men |= marker.eq_ignore_ascii_case("m");
            }
        }
    }
    for word in folded.split_whitespace() {
        women |= COMPATIBILITY_GRAMMAR.women_markers.contains(&word);
        men |= matches!(
            word,
            "men" | "mens" | "ncaam" | "mbb" | "masculino" | "masculina"
        );
    }
    match (women, men) {
        (true, false) => Some(Gender::Women),
        (false, true) => Some(Gender::Men),
        (true, true) => Some(Gender::Conflict),
        (false, false) => None,
    }
}

impl Gender {
    pub(super) fn allows_league(self, key: &str) -> bool {
        let women = league(key).is_some_and(|league| {
            league.matchup.guide_scope == (GuideLeagueScope::CollegeBasketball { women: true })
        });
        match self {
            Self::Women => women,
            Self::Men => !women,
            Self::Conflict => false,
        }
    }
}

pub(super) fn parse(raw_title: &str, raw_category: &str, broadcast: Broadcast) -> Option<Listing> {
    let category = iptv_search::fold(raw_category);
    let (title, grammar) = scoped_title(raw_title, &category);
    parse_folded(
        raw_title,
        raw_category,
        &title,
        &category,
        broadcast,
        grammar,
    )
}

fn parse_folded(
    raw_title: &str,
    raw_category: &str,
    title: &str,
    category: &str,
    broadcast: Broadcast,
    grammar: &GuideGrammar,
) -> Option<Listing> {
    let unmarked = strip_title_markers(title, grammar);
    let scoped_title = if broadcast == Broadcast::New {
        strip_new_league_prefix(unmarked, grammar)
    } else {
        unmarked
    };
    let (league, body) = league_and_body(scoped_title, category)?;
    let genders = [gender(raw_title, title), gender(raw_category, category)];
    let title_label = title_league(scoped_title).map(|(label, _)| label);
    let category_label = category_league(category);
    let college = Some(GuideLeague::CollegeBasketball);
    let college_listing = (title_label == college || category_label == college)
        && [title_label, category_label]
            .into_iter()
            .flatten()
            .all(|label| Some(label) == college);
    let league = if league == OTHER && college_listing {
        let mut cues = genders.into_iter().flatten();
        cues.next()
            .filter(|first| *first != Gender::Conflict && cues.all(|cue| cue == *first))
            .and_then(|gender| {
                college_basketball_competitions().find(|league| gender.allows_league(league.key))
            })
            .map_or(OTHER, |league| league.key)
    } else {
        league
    };
    if excludes_competition(league, title, category, grammar) {
        return None;
    }
    let kind = listing_kind(title, category, broadcast, grammar);
    let body = strip_title_markers(body, grammar);
    let identify_teams = |body: &str| {
        grammar.separators.iter().find_map(|separator| {
            let (left_name, right_name) = body.split_once(separator.text)?;
            let left = team(league, left_name);
            let right = team(league, right_name);
            let order = separator.venue_order.unwrap_or(grammar.listing_order);
            match (left, right) {
                (Some(left), Some(right)) if left.key != right.key => Some((
                    Vec::from(order.away_home(left, right)),
                    separator.venue_order.is_some(),
                )),
                (Some(known), None) if right_name == grammar.placeholder_title => {
                    Some((vec![known], false))
                }
                (None, Some(known)) if left_name == grammar.placeholder_title => {
                    Some((vec![known], false))
                }
                _ => None,
            }
        })
    };
    let gender_conflict = genders
        .into_iter()
        .flatten()
        .any(|hint| !hint.allows_league(league));
    let (teams, has_venue_order) = if gender_conflict {
        None
    } else {
        identify_teams(body).or_else(|| {
            if broadcast != Broadcast::New {
                return None;
            }
            strip_leading_word(body, grammar.new)
                .and_then(identify_teams)
                .or_else(|| strip_trailing_word(body, grammar.new).and_then(identify_teams))
        })
    }
    .unwrap_or_default();
    Some(Listing {
        league: LeagueKey(league.to_owned()),
        kind: if teams.len() != 2 && kind == AiringKind::FirstRun {
            AiringKind::Unknown
        } else {
            kind
        },
        teams,
        has_venue_order,
    })
}

/// Bootstrap competition recognition with the common vocabulary, then apply its dialect.
pub(super) fn scoped_title(raw: &str, category: &str) -> (String, &'static GuideGrammar) {
    scoped_title_using(raw, category, |key| matchup_for(key).grammar)
}

pub(super) fn scoped_title_using(
    raw: &str,
    category: &str,
    grammar_for: impl FnOnce(&str) -> &'static GuideGrammar,
) -> (String, &'static GuideGrammar) {
    let common = &COMPATIBILITY_GRAMMAR;
    let folded = fold_matchup(raw, common);
    let title = strip_new_league_prefix(strip_title_markers(&folded, common), common);
    let key = league_and_body(title, category).map_or(OTHER, |(key, _)| key);
    let grammar = grammar_for(key);
    if grammar == common {
        (folded, common)
    } else {
        (fold_matchup(raw, grammar), grammar)
    }
}

pub(super) fn fold_matchup(text: &str, grammar: &GuideGrammar) -> String {
    let fold_body = |body: &str| {
        let mut body = std::borrow::Cow::Borrowed(body);
        for &(raw, folded) in grammar.separator_folds {
            if body.contains(raw) {
                body = std::borrow::Cow::Owned(body.replace(raw, folded));
            }
        }
        iptv_search::fold(&body)
    };
    for delimiter in grammar.prefix_delimiters {
        if let Some((prefix, body)) = text.split_once(delimiter) {
            let prefix = iptv_search::fold(prefix);
            let unmarked = strip_title_markers(&prefix, grammar);
            let candidate = strip_leading_word(unmarked, grammar.new).unwrap_or(unmarked);
            if title_league(candidate).is_some_and(|(_, rest)| rest.is_empty()) {
                let body = fold_body(body);
                return if prefix == unmarked {
                    format!("{candidate} {body}")
                } else {
                    format!("{} {candidate} {body}", grammar.live)
                };
            }
        }
    }
    fold_body(text)
}

pub(super) fn strip_leading_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    text.strip_prefix(word)?.strip_prefix(' ')
}

fn strip_trailing_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    text.strip_suffix(word)?.strip_suffix(' ')
}

pub(super) fn strip_title_markers<'a>(mut title: &'a str, grammar: &GuideGrammar) -> &'a str {
    while let Some(next) =
        strip_leading_word(title, grammar.live).or_else(|| strip_trailing_word(title, grammar.live))
    {
        title = next;
    }
    title
}

pub(super) fn listing_kind(
    title: &str,
    category: &str,
    broadcast: Broadcast,
    grammar: &GuideGrammar,
) -> AiringKind {
    match airing_kind(category, Broadcast::Unknown, grammar) {
        kind @ (AiringKind::Replay | AiringKind::Studio | AiringKind::Placeholder) => kind,
        _ => airing_kind(title, broadcast, grammar),
    }
}

pub(super) fn lists_multiple_games(title: &str, subtitle: Option<&str>) -> bool {
    let multiple = |text: &str| text.contains(['•', '∙', '·']);
    multiple(title) || subtitle.is_some_and(multiple)
}

pub(super) fn subtitle_exclusion(raw: &str, grammar: &GuideGrammar) -> Option<AiringKind> {
    let title = fold_matchup(raw, grammar);
    // A tournament name can contain words such as classic.
    if has_word(&title, grammar.subtitle_replay_words) {
        Some(AiringKind::Replay)
    } else if has_word(&title, grammar.subtitle_studio_words) {
        Some(AiringKind::Studio)
    } else if airing_kind(&title, Broadcast::Unknown, grammar) == AiringKind::Placeholder {
        Some(AiringKind::Placeholder)
    } else {
        None
    }
}

pub(super) fn has_phrase(title: &str, phrase: &str) -> bool {
    title.match_indices(phrase).any(|(start, _)| {
        let end = start + phrase.len();
        (start == 0 || title.as_bytes()[start - 1] == b' ')
            && (end == title.len() || title.as_bytes()[end] == b' ')
    })
}

fn airing_kind(title: &str, broadcast: Broadcast, grammar: &GuideGrammar) -> AiringKind {
    let has_one_of = |phrases: &[&str]| phrases.iter().any(|phrase| has_phrase(title, phrase));
    if broadcast == Broadcast::PreviouslyShown || has_word(title, grammar.replay_words) {
        AiringKind::Replay
    } else if has_word(title, grammar.studio_words) || has_one_of(grammar.studio_phrases) {
        AiringKind::Studio
    } else if has_one_of(grammar.placeholder_phrases) || title == grammar.placeholder_title {
        AiringKind::Placeholder
    } else if broadcast == Broadcast::Live
        || strip_leading_word(title, grammar.live).is_some()
        || strip_trailing_word(title, grammar.live).is_some()
    {
        AiringKind::FirstRun
    } else {
        AiringKind::Unknown
    }
}

fn has_word(title: &str, words: &[&str]) -> bool {
    title.split_whitespace().any(|word| words.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premier_league_does_not_resolve_bare_club_suffixes() {
        for suffix in [
            "United", "Utd", "City", "Town", "Forest", "Palace", "Villa", "Albion", "AFC", "FC",
        ] {
            assert!(
                team_from_name("premier-league", suffix).is_none(),
                "{suffix}"
            );
        }
    }

    #[test]
    fn home_first_guide_rows_normalize_through_their_profile() {
        use iptv_core::sports::profile::{MatchupOrder, MatchupProfile};

        const HOME_FIRST: GuideGrammar = GuideGrammar {
            listing_order: MatchupOrder::HomeFirst,
            ..COMPATIBILITY_GRAMMAR
        };
        let profile = MatchupProfile {
            display_order: MatchupOrder::HomeFirst,
            grammar: &HOME_FIRST,
            ..*matchup_for("nba")
        };
        let title = "Lake City v Northport";
        let parsed = parse_folded(
            title,
            "NBA",
            &fold_matchup(title, profile.grammar),
            "nba",
            Broadcast::Live,
            profile.grammar,
        )
        .unwrap();
        let [away, home] = parsed.teams.as_slice() else {
            panic!("expected two exact teams");
        };
        assert_eq!(
            (&*away.key.0, &*home.key.0),
            ("nba:northport", "nba:lake-city")
        );
        let shipped = parse(title, "NBA", Broadcast::Live).unwrap();
        assert_eq!(shipped.teams[0].key, home.key);
        assert_eq!(shipped.teams[1].key, away.key);
    }

    #[test]
    fn roster_exact_alias_collisions_use_lookup_folding_and_are_declared() {
        for league in LEAGUES {
            let Some(roster) = league.roster else {
                continue;
            };
            let mut owners = BTreeMap::new();
            for entry in roster.active_entries() {
                let names = FoldedNames::new(entry);
                for alias in names.aliases() {
                    assert_eq!(
                        iptv_search::fold(alias),
                        alias,
                        "{}: {}",
                        league.key,
                        entry.key
                    );
                }
                for alias in names.exact() {
                    record_alias(&mut owners, alias.to_owned(), entry.key);
                }
            }
            let shared: Vec<_> = owners
                .iter()
                .filter_map(|(alias, owner)| owner.is_none().then_some(alias.as_str()))
                .collect();
            let declared: Vec<_> = roster
                .tsv
                .lines()
                .filter_map(|line| line.strip_prefix("# Shared exact aliases: "))
                .flat_map(|line| line.split('|'))
                .collect();
            assert_eq!(shared, declared, "{}", league.key);
        }
    }

    #[test]
    fn college_channel_aliases_require_explicit_scope() {
        let unscoped = "Briarport Coast at Quillgate St";
        assert!(channel_listing(unscoped).is_none());
        let marked = format!("NCAAF: {unscoped}");
        let listing = channel_listing(&marked).unwrap();
        assert_eq!(listing.league.0, "ncaaf");
        assert_eq!(listing.teams.len(), 2);
    }

    #[test]
    fn the_nfl_directory_lists_32_teams_in_eight_divisions_of_four() {
        let roster = league("nfl").unwrap().roster.unwrap();
        let mut divisions = BTreeMap::<_, usize>::new();
        for entry in roster.active_entries() {
            assert!(matches!(entry.group, Some("AFC" | "NFC")), "{entry:?}");
            assert!(
                matches!(entry.subgroup, Some("East" | "North" | "South" | "West")),
                "{entry:?}"
            );
            assert!(
                !entry.aliases.contains('\t')
                    && !entry.aliases.contains("AFC")
                    && !entry.aliases.contains("NFC"),
                "grouping stays out of the guide aliases"
            );
            *divisions.entry((entry.group, entry.subgroup)).or_default() += 1;
        }
        assert_eq!(roster.active_entries().count(), 32);
        assert_eq!(divisions.len(), 8);
        assert!(divisions.values().all(|teams| *teams == 4));
        use iptv_core::sports::leagues::Schedule;
        let nfl = LeagueKey("nfl".into());
        let nba = LeagueKey("nba".into());
        let listed = listed_teams(&nfl, Schedule::for_league(&nfl.0).empty_rows);
        assert!(listed.iter().all(|team| team.key.0.starts_with("nfl:")));
        assert_eq!(
            Schedule::for_league(&nba.0).empty_rows,
            EmptyRows::FollowedTeams
        );
        let nba_candidates = listed_teams(&nba, EmptyRows::FollowedTeams);
        assert!(!nba_candidates.is_empty());
        assert!(
            nba_candidates
                .iter()
                .all(|team| team.key.0.starts_with("nba:"))
        );
    }

    #[test]
    fn college_basketball_guide_display_uses_explicit_gender() {
        for (title, key) in [
            ("NCAAB: Northport at Lake City", OTHER),
            ("NCAAB: Northport at Lake City (W)", "ncaawb"),
            ("NCAAB: Northport at Lake City (M)", "ncaab"),
            ("NCAAB: Northport (W) at Lake City (M)", OTHER),
        ] {
            let listing = parse(title, "", Broadcast::Live).unwrap();
            assert_eq!(listing.league.0, key);
            for category in ["", "Sports"] {
                let marked_new = parse(&format!("New: {title}"), category, Broadcast::New).unwrap();
                assert_eq!(marked_new.league.0, key);
            }
        }
    }

    #[test]
    fn league_neutral_labels_need_a_unique_team_pair() {
        let listing = channel_listing("Ridgefield at High Plains").unwrap();
        assert_eq!(listing.league.0, "nfl");
        assert_eq!(listing.kind, AiringKind::Unknown);
        assert_eq!(listing.teams[0].key.0, "nfl:ridgefield");
        assert!(channel_listing("Northport vs Lake City").is_none());

        for league in ["nba", "nfl"] {
            let title = format!("{league} 7: Northport vs Lake City");
            let listing = channel_listing(&title).unwrap();
            assert_eq!(listing.league.0, league);
            assert_eq!(listing.teams[0].key.0, format!("{league}:northport"));
        }
        assert!(channel_listing("NBA: Ridgefield at High Plains").is_none());
    }

    #[test]
    fn league_wrappers_and_new_place_names_preserve_guide_identity() {
        let title = "NFL – New Harbor at High Plains";
        for broadcast in [Broadcast::Live, Broadcast::New] {
            let listing = parse(title, "NFL", broadcast).unwrap();
            assert_eq!(listing.teams[0].key.0, "nfl:new-harbor");
            assert_eq!(listing.teams[1].key.0, "nfl:high-plains");
        }
        let listing = parse("NFL: New Ridgefield at High Plains", "", Broadcast::New).unwrap();
        assert_eq!(listing.teams[0].key.0, "nfl:ridgefield");

        for category in ["NHL", "WBB"] {
            let listing = parse(title, category, Broadcast::Live).unwrap();
            assert!(listing.teams.is_empty());
            assert_ne!(listing.kind, AiringKind::FirstRun);
        }
    }

    #[test]
    fn a_live_league_prefix_marks_the_guide_airing_live() {
        for title in [
            "Live NBA: Northport at Lake City",
            "Live NBA - Northport at Lake City",
        ] {
            let listing = parse(title, "", Broadcast::Unknown).unwrap();
            assert_eq!(listing.league.0, "nba");
            assert_eq!(listing.teams.len(), 2);
            assert_eq!(listing.kind, AiringKind::FirstRun);
        }
    }

    #[test]
    fn a_new_suffix_does_not_strip_the_start_of_a_team_name() {
        let listing = parse("NFL: New Harbor at High Plains New", "", Broadcast::New).unwrap();
        let [away, home] = listing.teams.as_slice() else {
            panic!("expected an exact matchup");
        };
        assert_eq!(away.key.0, "nfl:new-harbor");
        assert_eq!(home.key.0, "nfl:high-plains");
    }

    #[test]
    fn exact_football_guide_aliases_remain_subject_to_airing_kind() {
        let first = parse(
            "NFL Football: Ridgefield at High Plains",
            "NFL",
            Broadcast::Live,
        )
        .unwrap();
        assert_eq!(first.kind, AiringKind::FirstRun);
        assert_eq!(first.teams[1].key.0, "nfl:high-plains");
        let replay = parse(
            "NFL Football: Ridgefield at High Plains",
            "NFL",
            Broadcast::PreviouslyShown,
        )
        .unwrap();
        assert_eq!(replay.kind, AiringKind::Replay);
        let conflicting = parse(
            "NFL Football: Ridgefield at High Plains",
            "NBA",
            Broadcast::Live,
        )
        .unwrap();
        assert_eq!(conflicting.league.0, OTHER);
        assert!(conflicting.teams.is_empty());
    }
}
