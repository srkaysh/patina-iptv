//! Reversible canonical event identity and locally scoped watch corrections.

use std::collections::{BTreeMap, BTreeSet};

use crate::live::Identity;

use super::{EventKey, FixtureRef, Interval, WatchOption};

/// A retained local or imported event record, before redirects are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    /// Original key, stable for the lifetime of the observation.
    pub key: EventKey,
    /// UTC instant first persisted, if the owner has stored this identity.
    pub persisted_at: Option<i64>,
}

/// The independently established evidence on which a verified link depends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkAuthority {
    /// A confirmed fixture identity in a provider's explicit namespace.
    Fixture(FixtureRef),
    /// A confirmed guide alias for an established provider event, the second key of the link.
    FixtureAlias(FixtureRef),
    /// A confirmed identity from a specific published lineup and airing.
    Airing {
        /// Exact channel and source incarnation.
        channel: Identity,
        /// Local airing interval used in the verification.
        interval: Interval,
    },
}

/// Two original event records known to describe the same game.
/// The owner publishes this only while its evidence is still authorized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedLink {
    /// Original event key.
    pub first: EventKey,
    /// Other original event key.
    pub second: EventKey,
    /// Verified evidence scope.
    pub authority: LinkAuthority,
    /// Revision of that evidence.
    pub revision: String,
}

/// Current event redirects. Every retained observation remains addressable
/// so the runtime can remove a link when its underlying evidence expires.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventLinks {
    records: BTreeMap<EventKey, Option<i64>>,
    redirects: BTreeMap<EventKey, EventKey>,
    projection: BTreeMap<EventKey, EventKey>,
}

impl EventLinks {
    /// Collapses connected components of currently verified links. A fixture alias keeps the
    /// established provider key. Other keys rank by persistence timestamp and then by key.
    ///
    /// The current owner supplies original records and only active links.
    /// Rebuilding from the narrower evidence restores the original identities
    /// after a source or provider loses authority for a link.
    pub fn from_verified(records: &[EventRecord], links: &[VerifiedLink]) -> Self {
        let mut originals = BTreeMap::new();
        for record in records {
            originals
                .entry(record.key.clone())
                .and_modify(|persisted_at| {
                    if persistence_rank(record.persisted_at) < persistence_rank(*persisted_at) {
                        *persisted_at = record.persisted_at;
                    }
                })
                .or_insert(record.persisted_at);
        }

        let mut neighbours: BTreeMap<&EventKey, Vec<&EventKey>> = BTreeMap::new();
        let mut provider_keys = BTreeSet::new();
        for link in links {
            if link.revision.is_empty() || link.first == link.second || !link.authority.is_scoped()
            {
                continue;
            }
            let (Some((first, _)), Some((second, _))) = (
                originals.get_key_value(&link.first),
                originals.get_key_value(&link.second),
            ) else {
                continue;
            };
            if matches!(link.authority, LinkAuthority::FixtureAlias(_)) {
                provider_keys.insert(second);
            }
            neighbours.entry(first).or_default().push(second);
            neighbours.entry(second).or_default().push(first);
        }

        let mut redirects = BTreeMap::new();
        let mut remaining: BTreeSet<_> = originals.keys().collect();
        while let Some(first) = remaining.pop_first() {
            let mut component = vec![first];
            let mut cursor = 0;
            while let Some(key) = component.get(cursor) {
                if let Some(next) = neighbours.get(key) {
                    component.extend(next.iter().copied().filter(|key| remaining.remove(key)));
                }
                cursor += 1;
            }

            let canonical = component
                .iter()
                .copied()
                .min_by_key(|key| {
                    (
                        !provider_keys.contains(key),
                        persistence_rank(originals.get(*key).copied().flatten()),
                        *key,
                    )
                })
                .unwrap_or(first);
            for key in component.into_iter().filter(|key| *key != canonical) {
                redirects.insert(key.clone(), canonical.clone());
            }
        }

        Self {
            records: originals,
            redirects,
            projection: BTreeMap::new(),
        }
    }

    /// Canonical event for a retained observation, including unlinked keys.
    pub fn canonical(&self, original: &EventKey) -> Option<&EventKey> {
        self.redirects
            .get(original)
            .or_else(|| self.records.get_key_value(original).map(|(key, _)| key))
    }

    /// All currently active redirects for publication with the original records.
    pub fn redirects(&self) -> impl Iterator<Item = (&EventKey, &EventKey)> {
        self.redirects.iter()
    }

    /// Adds same-game aliases for browsing and reminder lookup. Targets are
    /// surviving projected events. These aliases carry no verification authority.
    ///
    /// A key is never both redirected (by a verified link) and projected: the
    /// builders project only canonical keys, so the forward form (`game_of`)
    /// and the reverse form (`aliases_of`) cannot disagree about a key. Debug
    /// builds fail on such an input (owner decision 27, alias Q1).
    pub fn with_projection(mut self, aliases: BTreeMap<EventKey, EventKey>) -> Self {
        debug_assert!(
            aliases.keys().all(|key| !self.redirects.contains_key(key)),
            "a key is both redirected and projected: {:?}",
            aliases
                .keys()
                .filter(|key| self.redirects.contains_key(*key))
                .collect::<Vec<_>>()
        );
        self.projection = aliases;
        self
    }

    /// Resolves an observation to its current displayed game.
    pub fn projected(&self, original: &EventKey) -> Option<&EventKey> {
        let canonical = self.canonical(original);
        self.projection
            .get(canonical.unwrap_or(original))
            .or(canonical)
    }

    /// The game `original` is shown as: its projected game, else itself.
    pub fn game_of<'a>(&'a self, original: &'a EventKey) -> &'a EventKey {
        self.projected(original).unwrap_or(original)
    }

    /// Every original shown as `game`, redirected or projected (`game`
    /// itself is not listed).
    pub fn aliases_of<'a>(&'a self, game: &'a EventKey) -> impl Iterator<Item = &'a EventKey> {
        self.projection_redirects()
            .filter_map(move |(original, target)| (target == game).then_some(original))
    }

    /// The keys that belong to the game `original` is shown as: that game,
    /// then every original shown as it.
    pub fn keys_of(&self, original: &EventKey) -> Vec<EventKey> {
        let game = self.game_of(original);
        std::iter::once(game)
            .chain(self.aliases_of(game))
            .cloned()
            .collect()
    }

    /// Every game that has aliases, with its aliases: one pass for callers
    /// that look up many games.
    pub fn aliases_by_game(&self) -> BTreeMap<&EventKey, Vec<&EventKey>> {
        let mut games = BTreeMap::<_, Vec<_>>::new();
        for (original, game) in self.projection_redirects() {
            games.entry(game).or_default().push(original);
        }
        games
    }

    /// All aliases for visible game lookup, including currently verified links.
    pub fn projection_redirects(&self) -> impl Iterator<Item = (&EventKey, &EventKey)> {
        self.redirects
            .iter()
            .map(|(key, canonical)| (key, self.projection.get(canonical).unwrap_or(canonical)))
            .chain(self.projection.iter())
    }

    /// Original keys and their persistence rank, including those redirected.
    pub fn original_records(&self) -> impl Iterator<Item = (&EventKey, Option<i64>)> {
        self.records.iter().map(|(key, at)| (key, *at))
    }
}

fn persistence_rank(persisted_at: Option<i64>) -> (bool, Option<i64>) {
    (persisted_at.is_none(), persisted_at)
}

impl LinkAuthority {
    fn is_scoped(&self) -> bool {
        match self {
            Self::Fixture(fixture) | Self::FixtureAlias(fixture) => [
                &fixture.provider,
                &fixture.sport,
                &fixture.league,
                &fixture.event,
            ]
            .into_iter()
            .all(|part| !part.is_empty()),
            Self::Airing { channel, .. } => {
                !channel.incarnation.is_empty() && !channel.channel.is_empty()
            }
        }
    }
}

/// One explicit "Wrong game" choice bound to the original, local observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dismissal {
    /// Original fixture identity before any redirects.
    pub event: EventKey,
    /// The viewer's exact playlist incarnation and channel.
    pub channel: Identity,
    /// Specific airing the viewer dismissed.
    pub airing: Interval,
    /// Revision under which the dismissal was made.
    pub revision: String,
}

impl Dismissal {
    /// Captures the original option. Apply this before relabeling it for a merged row.
    pub fn for_original(option: &WatchOption) -> Self {
        Self {
            event: option.event.clone(),
            channel: option.channel.clone(),
            airing: option.airing,
            revision: option.revision.clone(),
        }
    }

    /// Whether this decision still applies to the same observed airing.
    /// A different revision requires fresh verification by the runtime.
    pub fn applies_to(&self, original: &WatchOption) -> bool {
        !self.revision.is_empty()
            && !self.channel.incarnation.is_empty()
            && self.event == original.event
            && self.channel == original.channel
            && self.airing == original.airing
            && self.revision == original.revision
    }
}

#[cfg(test)]
mod tests;
