//! ESPN broadcaster metadata can suggest local channels without creating airing proof.
use super::{SportsOption, SportsSnapshot, automatic, directory, fixtures};
use crate::inspection::SportsChannel;
use crate::sports::local;
use iptv_core::sports::{
    BroadcastOffer, EventKey, EventStatus, FixtureRef, Interval, TeamKey, WatchStatus,
    leagues::matchup_for,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

const MAX_PER_GAME: usize = 8;
const MAX_SUGGESTIONS: usize = 2_000;

type Pair = [TeamKey; 2];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Matchup {
    Canonical(Pair),
    Names([String; 2]),
}

#[derive(PartialEq, Eq)]
pub(in crate::sports) struct Game {
    identity: FixtureRef,
    key: EventKey,
    interval: Interval,
    teams: Option<Pair>,
    team_names: Option<[String; 2]>,
    upcoming_or_live: bool,
    offers: Vec<BroadcastOffer>,
}

impl Game {
    fn from_record(record: &fixtures::FixtureRecord, now: i64) -> Option<Self> {
        let interval = record.event.interval?;
        if !automatic::applies(record) {
            return None;
        }
        let mut teams = automatic::canonical_teams(record);
        if let Some(teams) = &mut teams {
            teams.sort_unstable();
        }
        let team_names = match record.event.participants.as_slice() {
            [left, right] => {
                let mut names = [
                    iptv_search::fold(&left.name),
                    iptv_search::fold(&right.name),
                ];
                names.sort_unstable();
                (!names[0].is_empty() && names[0] != names[1]).then_some(names)
            }
            _ => None,
        };
        Some(Self {
            identity: record.identity.clone(),
            key: record.event.key.clone(),
            interval,
            teams,
            team_names,
            upcoming_or_live: record.event.status != EventStatus::Final && interval.end() > now,
            offers: record.broadcasts.clone(),
        })
    }
}

pub(in crate::sports) fn games(observed: &fixtures::Observations, now: i64) -> Vec<Game> {
    let mut games: Vec<_> = observed
        .fresh_records()
        .filter_map(|record| Game::from_record(record, now))
        .collect();
    games.sort_unstable_by_key(|game| game.interval);
    games
}

pub(in crate::sports) struct Suggestions {
    game: Game,
    pub(in crate::sports) options: Vec<SuggestedChannel>,
}

pub(in crate::sports) struct SuggestedChannel {
    pub(in crate::sports) choice: SportsOption,
    named_slot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Station {
    name: String,
    language: Option<&'static str>,
    country: Option<&'static str>,
    side: Option<&'static str>,
}

struct Label {
    station: Station,
    quality: u8,
    inferred_network: bool,
}

fn language(word: &str) -> Option<&'static str> {
    match word {
        "en" | "eng" | "english" => Some("en"),
        "es" | "spa" | "spanish" | "espanol" | "castellano" | "deportes" => Some("es"),
        "fr" | "fra" | "fre" | "french" | "francais" => Some("fr"),
        "pt" | "por" | "portuguese" | "portugues" => Some("pt"),
        "de" | "deu" | "ger" | "german" | "deutsch" => Some("de"),
        "it" | "ita" | "italian" | "italiano" => Some("it"),
        _ => None,
    }
}

fn country(value: &str) -> Option<&'static str> {
    match value {
        "us" | "usa" | "united states" => Some("us"),
        "ca" | "can" | "canada" => Some("ca"),
        "uk" | "gb" | "united kingdom" => Some("gb"),
        "au" | "aus" | "australia" => Some("au"),
        "mx" | "mex" | "mexico" => Some("mx"),
        "es" | "esp" | "spain" | "espana" => Some("es"),
        _ => None,
    }
}

fn side(word: &str) -> Option<&'static str> {
    match word {
        "home" => Some("home"),
        "away" => Some("away"),
        _ => None,
    }
}

fn quality(word: &str) -> u8 {
    match word {
        "4k" | "2160p" | "uhd" => 4,
        "1080p" | "fhd" => 3,
        "720p" | "hd" => 2,
        "sd" => 1,
        _ => 0,
    }
}

fn call_sign(word: &str) -> bool {
    word.len() == 4
        && word.starts_with(['k', 'w'])
        && word.bytes().all(|byte| byte.is_ascii_lowercase())
}

fn network_affiliation(words: &[String]) -> Option<&'static str> {
    if words.iter().any(|word| {
        matches!(
            word.as_str(),
            "sports" | "news" | "business" | "deportes" | "plus"
        )
    }) {
        return None;
    }
    let local_edition = words
        .iter()
        .any(|word| call_sign(word) || matches!(word.as_str(), "east" | "west"));
    ["abc", "cbs", "nbc", "fox", "cw"]
        .into_iter()
        .find(|network| {
            let digits =
                |tail: &str| !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit());
            words
                .iter()
                .any(|word| word.strip_prefix(network).is_some_and(digits))
                || words
                    .windows(2)
                    .any(|pair| pair[0] == *network && digits(&pair[1]))
                || (local_edition && words.iter().any(|word| word == network))
        })
}

impl Label {
    fn new(label: &str) -> Self {
        let prefix = label
            .split_once(['|', ':'])
            .and_then(|(prefix, body)| Some((country(&iptv_search::fold(prefix))?, body)));
        let (country, name) = prefix.map_or((None, label), |(country, name)| (Some(country), name));
        let mut words = iptv_search::tokens(name);
        let quality_rank = words.iter().map(|word| quality(word)).max().unwrap_or(0);
        words.retain(|word| quality(word) == 0 && word != "hevc" && word != "h264");

        let mut audio = words.last().and_then(|word| language(word));
        if audio.is_some() && words.last().is_some_and(|word| word != "deportes") {
            words.pop();
            if audio == Some("es") && words.last().is_some_and(|word| word == "en") {
                words.pop();
            }
        }
        let edition = words.last().and_then(|word| side(word));
        if edition.is_some() {
            words.pop();
        }
        audio = audio.or_else(|| words.iter().any(|word| word == "deportes").then_some("es"));
        if let [call, suffix] = words.as_slice()
            && call_sign(call)
            && matches!(suffix.as_str(), "dt" | "tv")
        {
            words.pop();
        }
        Self {
            station: Station {
                name: words.concat(),
                language: audio,
                country,
                side: edition,
            },
            quality: quality_rank,
            inferred_network: false,
        }
    }

    fn epg_id(id: &str) -> Self {
        let Some((name, area)) = id.rsplit_once('.') else {
            return Self::new(id);
        };
        let Some(country) = country(&area.to_ascii_lowercase()) else {
            return Self::new(id);
        };
        let mut label = Self::new(name);
        label.station.country = Some(country);
        label
    }
}

struct Channel<'a> {
    row: &'a SportsChannel,
    label: Label,
    aliases: Vec<Label>,
    matchups: BTreeSet<Matchup>,
    event_slot: bool,
    replay: bool,
}

impl<'a> Channel<'a> {
    fn new(row: &'a SportsChannel) -> Self {
        let name = row.station_name.as_deref().unwrap_or(&row.name);
        let mut label = Label::new(name);
        let display = (name != row.name).then(|| Label::new(&row.name));
        if let Some(display) = &display {
            label.quality = label.quality.max(display.quality);
        }
        let epg = row.epg_name.as_deref().map(Label::new);
        let id = row.epg_id.as_deref().map(Label::epg_id);
        let mut aliases: Vec<_> = [display, epg, id].into_iter().flatten().collect();
        for alias in &aliases {
            if label.station.name.is_empty() {
                label.station.name.clone_from(&alias.station.name);
            }
            label.station.language = label.station.language.or(alias.station.language);
            label.station.country = label.station.country.or(alias.station.country);
            label.station.side = label.station.side.or(alias.station.side);
        }

        let names = std::iter::once(name)
            .chain(Some(row.name.as_str()).filter(|other| *other != name))
            .chain(row.epg_name.as_deref());
        let matchups: BTreeSet<_> = names
            .clone()
            .flat_map(|name| {
                std::iter::once(name).chain(name.rsplit(['|', ':']).next().map(str::trim))
            })
            .flat_map(|title| {
                [
                    automatic::channel_pair(title).map(Matchup::Canonical),
                    directory::slot_team_names(title).map(Matchup::Names),
                ]
                .into_iter()
                .flatten()
            })
            .collect();
        let event_slot = !matchups.is_empty() || names.clone().any(numbered_slot);
        let replay = names.clone().any(|name| {
            iptv_search::tokens(name)
                .iter()
                .any(|word| matches!(word.as_str(), "replay" | "encore" | "delayed" | "timeshift"))
        });
        if !event_slot {
            let words = iptv_search::tokens(name);
            let mut call_signs = words.iter().filter(|word| call_sign(word));
            if let Some(call) = call_signs.next().filter(|_| call_signs.next().is_none()) {
                aliases.push(Label::new(call));
            }
            if let Some(network) = network_affiliation(&words) {
                let mut alias = Label::new(network);
                alias.inferred_network = true;
                aliases.push(alias);
            }
        }
        Self {
            row,
            label,
            aliases,
            matchups,
            event_slot,
            replay,
        }
    }
}

fn numbered_slot(name: &str) -> bool {
    let words = iptv_search::tokens(name);
    words.windows(2).any(|pair| {
        pair[1].bytes().all(|byte| byte.is_ascii_digit())
            && (matches!(
                pair[0].as_str(),
                "event" | "game" | "slot" | "feed" | "match" | "popup" | "ppv" | "pass" | "plus"
            ) || fixtures::espn_league(&pair[0]).is_some())
    })
}

// Only the provider's original group and station may identify a team.
// Guide aliases and viewer renames can describe a different broadcast.
fn dedicated_team(row: &SportsChannel) -> Option<TeamKey> {
    fn without_country(label: &str) -> &str {
        label
            .split_once(' ')
            .filter(|(prefix, _)| country(prefix).is_some())
            .map_or(label, |(_, rest)| rest)
    }
    let group = iptv_search::fold(row.group_name.as_deref()?);
    let directory::GuideLeague::Competition(league) =
        directory::category_league(without_country(&group))?
    else {
        return None;
    };
    let station = iptv_search::fold(row.station_name.as_deref()?);
    let mut name = without_country(&station);
    if let Some((prefix, rest)) = directory::title_league(name) {
        if !prefix.accepts(league.key) {
            return None;
        }
        name = rest;
    }
    while let Some((rest, suffix)) = name.rsplit_once(' ') {
        if quality(suffix) == 0 {
            break;
        }
        name = rest;
    }
    Some(directory::team_from_name(league.key, name)?.key)
}

struct Offer {
    keys: Vec<String>,
    language: Option<&'static str>,
    country: Option<&'static str>,
    side: Option<&'static str>,
    specific: bool,
}

impl Offer {
    fn new(offer: &BroadcastOffer) -> Self {
        let network = Label::new(&offer.network).station;
        let affiliate = offer
            .affiliate
            .as_deref()
            .map(Label::new)
            .filter(|label| !label.station.name.is_empty());
        let area = offer.region.as_deref().map(iptv_search::fold);
        let market = area.as_deref().and_then(country);
        let side = area.as_deref().and_then(side);
        let region = area.as_deref().filter(|value| {
            market.is_none()
                && side.is_none()
                && !matches!(
                    *value,
                    "" | "local" | "regional" | "national" | "international"
                )
        });
        let (mut keys, specific) = if let Some(affiliate) = &affiliate {
            let affiliate = &affiliate.station.name;
            (
                vec![
                    affiliate.clone(),
                    format!("{}{affiliate}", network.name),
                    format!("{affiliate}{}", network.name),
                ],
                true,
            )
        } else if let Some(region) = region {
            let area_words = iptv_search::tokens(region);
            let region = Label::new(region).station.name;
            let network = &network.name;
            // Some broadcaster names already include their region.
            let matches_region = iptv_search::tokens(&offer.network)
                .windows(area_words.len())
                .any(|words| words == area_words);
            let mut keys = vec![format!("{network}{region}"), format!("{region}{network}")];
            if matches_region {
                keys.push(network.clone());
            }
            (keys, true)
        } else {
            (vec![network.name], false)
        };
        keys.retain(|key| key.chars().any(char::is_alphabetic));

        Self {
            keys,
            language: offer
                .language
                .as_deref()
                .and_then(|value| {
                    iptv_search::tokens(value)
                        .first()
                        .and_then(|word| language(word))
                })
                .or_else(|| affiliate.as_ref().and_then(|label| label.station.language))
                .or(network.language),
            country: market.or(network.country),
            side: side.or(network.side),
            specific,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    matchup: bool,
    team: bool,
    affiliate: bool,
    audio: bool,
    market: bool,
    direct: bool,
    quality: u8,
}

fn match_offer(channel: &Channel<'_>, alias: &Label, offer: &Offer) -> Option<Rank> {
    let label = &channel.label.station;
    let audio = label.language.or(alias.station.language);
    let country = label.country.or(alias.station.country);
    let side = label.side.or(alias.station.side);
    let compatible = |local: Option<&str>, remote: Option<&str>| {
        local
            .zip(remote)
            .is_none_or(|(local, remote)| local == remote)
    };
    if !compatible(audio, offer.language)
        || !compatible(country, offer.country)
        || !compatible(side, offer.side)
    {
        return None;
    }
    Some(Rank {
        matchup: false,
        team: false,
        affiliate: offer.specific,
        audio: audio.is_some() && audio == offer.language,
        market: country.is_some() && country == offer.country
            || side.is_some() && side == offer.side,
        direct: !alias.inferred_network,
        quality: channel.label.quality,
    })
}

pub(in crate::sports) fn collect<'a>(
    games: Vec<Game>,
    guide_window: Interval,
    rows: &[SportsChannel],
    choices: impl IntoIterator<Item = &'a SportsOption>,
) -> Vec<Suggestions> {
    if !games.iter().any(|game| game.upcoming_or_live) {
        return Vec::new();
    }
    let offers: Vec<Vec<_>> = games
        .iter()
        .map(|game| game.offers.iter().map(Offer::new).collect())
        .collect();
    let wanted: BTreeSet<_> = offers
        .iter()
        .flatten()
        .flat_map(|offer| &offer.keys)
        .collect();
    let channels: Vec<_> = rows.iter().map(Channel::new).collect();
    let mut by_team = BTreeMap::<TeamKey, Vec<usize>>::new();
    let mut by_station = BTreeMap::<&str, Vec<(usize, &Label)>>::new();
    let mut fixtures_by_matchup = BTreeMap::<Matchup, Vec<usize>>::new();
    for (index, game) in games.iter().enumerate() {
        for matchup in [
            game.teams.clone().map(Matchup::Canonical),
            game.team_names.clone().map(Matchup::Names),
        ]
        .into_iter()
        .flatten()
        {
            fixtures_by_matchup.entry(matchup).or_default().push(index);
        }
    }
    let mut slots_by_fixture = vec![Vec::new(); games.len()];
    for (index, channel) in channels.iter().enumerate() {
        if channel.replay {
            continue;
        }
        let mut fixtures = channel
            .matchups
            .iter()
            .filter_map(|matchup| fixtures_by_matchup.get(matchup))
            .flatten();
        if let Some(first) = fixtures.next()
            && fixtures.all(|other| other == first)
        {
            slots_by_fixture[*first].push(index);
        }
        if !channel.event_slot {
            if let Some(team) = dedicated_team(channel.row) {
                by_team.entry(team).or_default().push(index);
            }
            for alias in std::iter::once(&channel.label).chain(&channel.aliases) {
                if wanted.contains(&alias.station.name) {
                    by_station
                        .entry(&alias.station.name)
                        .or_default()
                        .push((index, alias));
                }
            }
        }
    }
    let mut by_channel = BTreeMap::<(i64, &str), Vec<&SportsOption>>::new();
    for choice in choices.into_iter().filter(|choice| choice.can_dismiss()) {
        let channel = &choice.option.channel;
        by_channel
            .entry((channel.source, &channel.channel))
            .or_default()
            .push(choice);
    }

    let mut remaining = MAX_SUGGESTIONS;
    let mut output = Vec::new();
    for ((game, slots), broadcasters) in games.into_iter().zip(slots_by_fixture).zip(&offers) {
        if remaining == 0 {
            break;
        }
        if !game.upcoming_or_live {
            continue;
        }
        let mut matches = BTreeMap::new();
        for offer in broadcasters {
            for (index, alias) in offer
                .keys
                .iter()
                .filter_map(|key| by_station.get(key.as_str()))
                .flatten()
                .copied()
            {
                if let Some(rank) = match_offer(&channels[index], alias, offer) {
                    matches
                        .entry(index)
                        .and_modify(|prior: &mut Rank| *prior = (*prior).max(rank))
                        .or_insert(rank);
                }
            }
        }
        // A dedicated station can carry successive fixtures for the same
        // team. Unlike a named event slot, it is not tied to a single game.
        for team in game.teams.iter().flatten() {
            for &index in by_team.get(team).into_iter().flatten() {
                let channel = &channels[index];
                // Independent broadcaster evidence retains its own rank and rules.
                matches.entry(index).or_insert(Rank {
                    matchup: false,
                    team: true,
                    affiliate: false,
                    audio: false,
                    market: false,
                    direct: true,
                    quality: channel.label.quality,
                });
            }
        }
        for index in slots {
            matches.insert(
                index,
                Rank {
                    matchup: true,
                    team: false,
                    affiliate: false,
                    audio: false,
                    market: false,
                    direct: true,
                    quality: channels[index].label.quality,
                },
            );
        }

        let mut ranked: Vec<_> = matches.into_iter().collect();
        ranked.sort_unstable_by_key(|&(index, rank)| (Reverse(rank), &channels[index].row.key));
        let existing = |index: usize| {
            let key = &channels[index].row.key;
            by_channel.get(&(key.source.0, key.content.as_str()))
        };
        // A definite guide airing takes precedence over a guessed copy of the same station.
        let mut stations: BTreeSet<_> = ranked
            .iter()
            .filter(|(index, _)| {
                !channels[*index].label.station.name.is_empty()
                    && existing(*index).is_some_and(|choices| {
                        choices.iter().any(|choice| {
                            choice.option.status == WatchStatus::Confirmed
                                && covers_game(choice, &game)
                        })
                    })
            })
            .map(|(index, _)| {
                let entry = &channels[*index];
                (entry.row.key.source, &entry.label.station)
            })
            .collect();
        let options: Vec<_> = ranked
            .into_iter()
            .filter(|(index, rank)| {
                let entry = &channels[*index];
                // Keep occupied rows through the confirmed-station pass above
                // so unlisted quality variants cannot duplicate a proven feed.
                if rank.team
                    && (game.interval.start() < guide_window.start()
                        || game.interval.end() > guide_window.end()
                        || entry.row.occupied.iter().any(|span| {
                            span.from < game.interval.end() && game.interval.start() < span.to
                        }))
                {
                    return false;
                }
                !existing(*index)
                    .is_some_and(|choices| choices.iter().any(|choice| covers_game(choice, &game)))
                    && (entry.label.station.name.is_empty()
                        || stations.insert((entry.row.key.source, &entry.label.station)))
            })
            .take(MAX_PER_GAME.min(remaining))
            .map(|(index, rank)| SuggestedChannel {
                choice: local::channel_hint(channels[index].row, game.key.clone(), game.interval),
                named_slot: rank.matchup,
            })
            .collect();
        if !options.is_empty() {
            remaining -= options.len();
            output.push(Suggestions { game, options });
        }
    }
    output
}

fn covers_game(choice: &SportsOption, game: &Game) -> bool {
    let airing = choice.option.airing;
    if !airing.overlaps(game.interval) {
        return false;
    }
    let aligned = matchup_for(&game.identity.league)
        .timing
        .aligns(game.interval.start(), airing.start());
    let authoritative = matches!(
        choice.option.status,
        WatchStatus::Confirmed | WatchStatus::Restricted
    );
    (authoritative && (aligned || airing.contains(game.interval.start())))
        || (aligned
            && game.teams.as_ref().is_some_and(|teams| {
                choice
                    .proof()
                    .is_ok_and(|proof| automatic::local_pair(&proof.event).as_ref() == Some(teams))
            }))
}

pub(in crate::sports) fn current(
    suggestions: Vec<Suggestions>,
    observed: &fixtures::Observations,
    now: i64,
) -> Vec<SportsOption> {
    if suggestions.is_empty() {
        return Vec::new();
    }
    // Fixtures can change while the authorized lineup read is in flight.
    let current: BTreeMap<_, _> = observed
        .fresh_records()
        .filter_map(|record| Game::from_record(record, now))
        .map(|game| (game.identity.clone(), game))
        .collect();
    suggestions
        .into_iter()
        .filter(|set| current.get(&set.game.identity) == Some(&set.game))
        .flat_map(|set| {
            let ambiguous = set.options.iter().any(|option| option.named_slot)
                && current.values().any(|other| {
                    other.identity != set.game.identity
                        && (set.game.teams.is_some() && set.game.teams == other.teams
                            || set.game.team_names.is_some()
                                && set.game.team_names == other.team_names)
                });
            set.options
                .into_iter()
                .filter(move |option| !option.named_slot || !ambiguous)
                .map(|option| option.choice)
        })
        .collect()
}

pub(in crate::sports) fn attach(snapshot: &mut SportsSnapshot, options: Vec<SportsOption>) {
    if options.is_empty() {
        return;
    }
    let key = |choice: &SportsOption| {
        let channel = &choice.option.channel;
        (
            choice.option.event.clone(),
            channel.source,
            channel.incarnation.clone(),
            channel.channel.clone(),
        )
    };
    let mut published: BTreeSet<_> = snapshot.options.iter().map(key).collect();
    for mut choice in options {
        if let Some(canonical) = snapshot.links.projected(&choice.option.event) {
            choice.option.event = canonical.clone();
        }
        if snapshot.fixture_events.contains(&choice.option.event) && published.insert(key(&choice))
        {
            snapshot.options.push(choice);
        }
    }
}

#[cfg(test)]
mod tests;
