//! Consolidates Sports occurrences without establishing airing authority.

use super::{SportsSnapshot, directory};
use iptv_core::sports::{
    Event, EventKey, EventStatus, Interval, LeagueKey, TeamKey, leagues::matchup_for,
};
use std::collections::{BTreeMap, BTreeSet};

struct Game<'a> {
    event: &'a Event,
    teams: Vec<TeamKey>,
    interval: Interval,
    airings: Vec<Interval>,
    fixture: bool,
    verified: bool,
}

impl Game<'_> {
    fn start(&self) -> i64 {
        self.interval.start()
    }

    fn same_pair_slot(&self, other: &Self) -> bool {
        let timing = matchup_for(&self.event.league.0).timing;
        self.overlaps(other)
            || timing.aligns(self.start(), other.start())
            || !self.fixture && timing.aligns(other.start(), self.start())
            || self
                .airings
                .iter()
                .any(|airing| other.airings.iter().any(|other| airing.overlaps(*other)))
    }

    fn intervals(&self) -> impl Iterator<Item = Interval> {
        if self.fixture || self.airings.is_empty() {
            std::slice::from_ref(&self.interval)
        } else {
            &self.airings
        }
        .iter()
        .copied()
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.intervals()
            .any(|left| other.intervals().any(|right| left.overlaps(right)))
    }

    fn conflicts_with(&self, other: &Self, teams: &[TeamKey]) -> bool {
        self.event.league == other.event.league
            && self.overlaps(other)
            && teams.iter().any(|key| other.teams.contains(key))
    }
}

pub(super) fn consolidate(snapshot: &mut SportsSnapshot) -> BTreeMap<EventKey, EventKey> {
    let mut local = BTreeMap::<_, (Vec<_>, bool)>::new();
    for choice in &snapshot.options {
        if let Ok(proof) = choice.proof() {
            let (airings, verified) = local.entry(&choice.option.event).or_default();
            airings.push(proof.airing);
            // Dismissing a broadcast must not move the game or change its key.
            *verified |= proof.initially_confirmed;
        }
    }
    let mut games: Vec<_> = snapshot
        .events
        .iter()
        .filter_map(|event| {
            let interval = event.interval?;
            let fixture = snapshot.fixture_events.contains(&event.key);
            let teams = directory::matchup_teams(event);
            if !(1..=2).contains(&teams.len()) {
                return None;
            }
            let (airings, verified) = local.remove(&event.key).unwrap_or_default();
            Some(Game {
                event,
                teams,
                interval,
                airings,
                fixture,
                verified,
            })
        })
        .collect();
    games.sort_unstable_by_key(|game| {
        (!game.fixture, !game.verified, game.start(), &game.event.key)
    });

    let (mut groups, ambiguous) = combine_pair_listings(&games);
    let mut winners: Vec<usize> = Vec::new();
    let mut hidden = BTreeSet::new();
    let mut participants = BTreeMap::new();
    for index in 0..games.len() {
        if groups[index] != index {
            continue;
        }
        if ambiguous.contains(&index) {
            hidden.insert(index);
            continue;
        }
        let game = &games[index];
        let mut overlapping = winners
            .iter()
            .copied()
            .filter(|&winner| game.conflicts_with(&games[winner], &game.teams));
        let Some(winner) = overlapping.next() else {
            winners.push(index);
            continue;
        };
        let selected = &games[winner];
        let enrich = selected.teams.len() < game.teams.len();
        if overlapping.next().is_none()
            && !(selected.fixture && game.fixture)
            && (game.teams == selected.teams || game.teams.len() == 1 || selected.teams.len() == 1)
            && (!enrich
                || winners.iter().all(|&other| {
                    other == winner || !selected.conflicts_with(&games[other], &game.teams)
                }))
        {
            groups[index] = winner;
            if enrich {
                participants.insert(
                    selected.event.key.clone(),
                    (
                        game.event.participants.clone(),
                        snapshot.venue_roles.get(&game.event.key).copied(),
                    ),
                );
                let teams = game.teams.clone();
                games[winner].teams = teams;
            }
        } else {
            hidden.insert(index);
        }
    }

    let mut intervals = clip_consecutive_games(&games, winners);
    let mut aliases = BTreeMap::new();
    let mut suppressed = BTreeSet::new();
    let mut live = BTreeSet::new();
    for (index, game) in games.iter().enumerate() {
        let mut winner = groups[index];
        while winner != groups[winner] {
            winner = groups[winner];
        }
        if hidden.contains(&winner) {
            suppressed.insert(game.event.key.clone());
        } else if winner != index {
            let selected = &games[winner];
            aliases.insert(game.event.key.clone(), selected.event.key.clone());
            if !selected.fixture && game.event.status == EventStatus::Live {
                live.insert(selected.event.key.clone());
            }
        }
    }

    // A postponed fixture can outlast its freshness in the display cache.
    let postponed: BTreeSet<_> = snapshot
        .events
        .iter()
        .filter(|event| event.status == EventStatus::Postponed)
        .map(|event| &event.key)
        .collect();
    snapshot.options.retain_mut(|choice| {
        if let Some(target) = aliases.get(&choice.option.event) {
            choice.display_under(target);
        }
        !suppressed.contains(&choice.option.event) && !postponed.contains(&choice.option.event)
    });
    snapshot.events.retain_mut(|event| {
        if suppressed.contains(&event.key) {
            if snapshot.fixture_events.contains(&event.key) {
                snapshot.suppressed_fixtures.push(event.clone());
            }
            return false;
        }
        if let Some((teams, roles)) = participants.remove(&event.key) {
            event.participants = teams;
            if let Some(roles) = roles {
                snapshot.venue_roles.insert(event.key.clone(), roles);
            } else {
                snapshot.venue_roles.remove(&event.key);
            }
        }
        if live.contains(&event.key) {
            event.status = EventStatus::Live;
        }
        if let Some(interval) = intervals.remove(&event.key) {
            event.interval = Some(interval);
        }
        !aliases.contains_key(&event.key)
    });
    for key in suppressed {
        snapshot.search.remove(&key);
        snapshot.fixture_events.remove(&key);
        snapshot.fixture_event_labels.remove(&key);
        snapshot.broadcast_networks.remove(&key);
        snapshot.venue_roles.remove(&key);
    }
    for (original, target) in &aliases {
        snapshot.venue_roles.remove(original);
        if let Some(words) = snapshot.search.remove(original) {
            snapshot
                .search
                .entry(target.clone())
                .or_default()
                .extend(words);
        }
    }
    aliases
}

fn combine_pair_listings(games: &[Game<'_>]) -> (Vec<usize>, BTreeSet<usize>) {
    let mut pairs = BTreeMap::<(&LeagueKey, &[TeamKey]), Vec<usize>>::new();
    for (index, game) in games.iter().enumerate() {
        if game.teams.len() == 2 {
            pairs
                .entry((&game.event.league, &game.teams))
                .or_default()
                .push(index);
        }
    }
    let mut groups: Vec<_> = (0..games.len()).collect();
    let mut ambiguous = BTreeSet::new();
    for pair in pairs.values() {
        let fixtures: Vec<_> = pair
            .iter()
            .copied()
            .filter(|&index| games[index].fixture)
            .collect();
        if fixtures.len() > 1 {
            for &index in pair.iter().filter(|&&index| !games[index].fixture) {
                if fixtures
                    .iter()
                    .filter(|&&fixture| games[fixture].same_pair_slot(&games[index]))
                    .nth(1)
                    .is_some()
                {
                    ambiguous.insert(index);
                }
            }
        }
        // Absorb connected guide observations in priority order. Distinct
        // provider records retain their identity even when their times conflict.
        for &winner in pair {
            if groups[winner] != winner || ambiguous.contains(&winner) {
                continue;
            }
            let mut connected = vec![winner];
            while let Some(index) = connected.pop() {
                for &other in pair {
                    if other > winner
                        && groups[other] == other
                        && !games[other].fixture
                        && !ambiguous.contains(&other)
                        && games[index].same_pair_slot(&games[other])
                    {
                        groups[other] = winner;
                        connected.push(other);
                    }
                }
            }
        }
    }
    (groups, ambiguous)
}

fn clip_consecutive_games(
    games: &[Game<'_>],
    mut winners: Vec<usize>,
) -> BTreeMap<EventKey, Interval> {
    winners.sort_unstable_by_key(|&index| games[index].start());
    let mut next_start = BTreeMap::new();
    let mut intervals = BTreeMap::new();
    for game in winners.into_iter().rev().map(|index| &games[index]) {
        let next = game
            .teams
            .iter()
            .filter_map(|team| next_start.insert((&game.event.league, team), game.start()))
            .min();
        // Disjoint broadcasts can fall within a nominal game block. Give the
        // next game its own space on both team rows without changing either airing.
        if let Some(start) = next.filter(|&start| start < game.interval.end())
            && let Some(interval) = Interval::new(game.start(), start)
        {
            intervals.insert(game.event.key.clone(), interval);
        }
    }
    intervals
}
