//! Reversible fixture linkage over exact approved provider and airing identities.
use super::{SportsOption, SportsSnapshot, directory, fixtures};
#[cfg(test)]
use iptv_core::sports::Team;
use iptv_core::sports::identity::{EventLinks, EventRecord, LinkAuthority, VerifiedLink};
use iptv_core::sports::{
    EventKey, EventStatus, FixtureRef, Matchup, TeamKey, VenueRole, WatchStatus,
    leagues::matchup_for, profile::MatchupOrder,
};
use iptv_library::inspection::{SportsDismissal, SportsFixtureApproval};
use std::collections::{BTreeMap, BTreeSet};

pub(super) mod automatic;
pub(super) mod broadcasters;
mod display;

/// An assessor explicitly links this approved fixture reference and participant mapping
/// to an already corroborated airing. No name match alone creates this authority.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureLinkApproval {
    pub(super) row: SportsFixtureApproval,
}

#[cfg(any(test, feature = "test-support"))]
impl FixtureLinkApproval {
    /// Records reviewed fixture team keys ordered like the local event's participants.
    pub fn new(
        fixture: FixtureRef,
        local: &SportsOption,
        fixture_teams: [TeamKey; 2],
        revision: String,
    ) -> Option<Self> {
        let proof = local.proof().ok()?;
        if !proof.initially_confirmed
            || fixture.league != proof.event.league.0
            || fixture_teams[0] == fixture_teams[1]
            || revision.is_empty()
        {
            return None;
        }
        Some(Self {
            row: SportsFixtureApproval {
                fixture: iptv_library::inspection::SportsFixtureRef {
                    provider: fixture.provider,
                    sport: fixture.sport,
                    league: fixture.league,
                    event: fixture.event,
                },
                airing: proof.dismissal.clone(),
                fixture_teams: fixture_teams.map(|team| team.0),
                review_revision: revision,
                persisted_at: 0,
            },
        })
    }
}

fn automatic_candidates(
    snapshot: &SportsSnapshot,
    fixtures: &fixtures::Observations,
    now: i64,
) -> Vec<SportsFixtureApproval> {
    let mut candidates = automatic::approvals(fixtures.fresh_records(), &snapshot.options, now);
    candidates.retain(|candidate| {
        !snapshot.fixture_approvals.iter().any(|reviewed| {
            reviewed.review_revision != automatic::REVISION
                && (reviewed.fixture == candidate.fixture
                    || reviewed.airing.event == candidate.airing.event)
        })
    });
    candidates
}

fn same_automatic_approval(left: &SportsFixtureApproval, right: &SportsFixtureApproval) -> bool {
    left.fixture == right.fixture
        && left.airing == right.airing
        && left.fixture_teams == right.fixture_teams
        && left.review_revision == right.review_revision
}

pub(super) fn pending_automatic_approvals(
    snapshot: &SportsSnapshot,
    fixtures: &fixtures::Observations,
    now: i64,
) -> Vec<SportsFixtureApproval> {
    const APPROVAL_WRITE_LIMIT: usize = 256;
    automatic_candidates(snapshot, fixtures, now)
        .into_iter()
        .filter(|candidate| {
            !snapshot
                .fixture_approvals
                .iter()
                .any(|saved| same_automatic_approval(saved, candidate))
                && snapshot.options.iter().any(|option| {
                    option.option.status == iptv_core::sports::WatchStatus::Confirmed
                        && option
                            .proof()
                            .is_ok_and(|proof| proof.dismissal == candidate.airing)
                })
        })
        .take(APPROVAL_WRITE_LIMIT)
        .collect()
}

pub(super) fn project(snapshot: &mut SportsSnapshot, fixtures: fixtures::Observations, now: i64) {
    use fixtures::{
        FixtureCoverage::{Complete, Partial, Stale},
        TeamLogoObservation,
    };

    snapshot.fixture_coverage = fixtures.summary();
    snapshot
        .complete_fixture_windows
        .clone_from(&fixtures.complete_windows);
    let candidates = automatic_candidates(snapshot, &fixtures, now);
    let hints = automatic::name_hints(fixtures.fresh_records(), &snapshot.options);
    let mut originals: BTreeMap<_, _> = snapshot
        .events
        .iter()
        .map(|event| (event.key.clone(), None))
        .chain(
            fixtures
                .records
                .iter()
                .map(|record| (record.event.key.clone(), None)),
        )
        .collect();
    let mut active = BTreeMap::<FixtureRef, Vec<&SportsFixtureApproval>>::new();
    let mut verified = Vec::new();
    let mut published_mappings = BTreeMap::new();
    if !candidates.is_empty()
        || fixtures
            .coverage
            .values()
            .any(|coverage| matches!(coverage, Complete | Partial))
    {
        let airings: BTreeMap<&SportsDismissal, &SportsOption> = snapshot
            .options
            .iter()
            .filter_map(|option| {
                let proof = option.proof().ok()?;
                (proof.fixture.as_ref().is_none_or(|fixture| !fixture.direct)
                    && proof.initially_confirmed
                    && proof.fresh_until.is_some_and(|until| now < until))
                .then_some((&proof.dismissal, option))
            })
            .collect();
        let reviewed = snapshot.fixture_approvals.iter().filter(|approval| {
            approval.review_revision != automatic::REVISION
                && match fixtures.coverage.get(&iptv_core::sports::LeagueKey(
                    approval.fixture.league.clone(),
                )) {
                    Some(Complete) => true,
                    Some(Partial) => approval.fixture.provider == "espn",
                    _ => false,
                }
        });
        let auto = snapshot.fixture_approvals.iter().filter(|saved| {
            candidates
                .iter()
                .any(|candidate| same_automatic_approval(saved, candidate))
        });
        for approval in reviewed.chain(auto) {
            let Some(local) = airings.get(&approval.airing) else {
                continue;
            };
            let Some(known) = originals.get_mut(&local.option.event) else {
                continue;
            };
            let first = approval.persisted_at;
            *known = Some(known.map_or(first, |recorded: i64| recorded.min(first)));
            let fixture = &approval.fixture;
            active
                .entry(FixtureRef {
                    provider: fixture.provider.clone(),
                    sport: fixture.sport.clone(),
                    league: fixture.league.clone(),
                    event: fixture.event.clone(),
                })
                .or_default()
                .push(approval);
        }
        for record in &fixtures.records {
            let Some(approvals) = active.get(&record.identity) else {
                continue;
            };
            let corroborated: Vec<_> = approvals
                .iter()
                .filter_map(|approval| {
                    let option = airings.get(&approval.airing)?;
                    let mapping = verified_mapping(record, option, approval)?;
                    Some((*approval, *option, mapping))
                })
                .collect();
            let Some((_, _, first_mapping)) = corroborated.first() else {
                continue;
            };
            // Compare the actual team associations. Reviewed feeds can list the
            // same teams in reverse order, but must agree on their identities.
            if corroborated
                .iter()
                .any(|(_, _, mapping)| mapping != first_mapping)
            {
                continue;
            }
            for (approval, option, mapping) in corroborated {
                published_mappings.insert(
                    (record.identity.clone(), option.option.event.clone()),
                    mapping,
                );
                verified.push(VerifiedLink {
                    first: option.option.event.clone(),
                    second: record.event.key.clone(),
                    authority: LinkAuthority::Fixture(record.identity.clone()),
                    revision: approval.review_revision.clone(),
                });
            }
        }
    }
    let mut guide_aliases = BTreeMap::<EventKey, Option<VerifiedLink>>::new();
    for option in &snapshot.options {
        let Ok(proof) = option.proof() else {
            continue;
        };
        if let Some(fixture) = &proof.fixture
            && let Some(guide_event) = &fixture.guide_event
            && proof.initially_confirmed
        {
            guide_aliases
                .entry(guide_event.clone())
                .and_modify(|linked| {
                    if linked
                        .as_ref()
                        .is_some_and(|link| link.second != fixture.event)
                    {
                        *linked = None;
                    }
                })
                .or_insert_with(|| {
                    Some(VerifiedLink {
                        first: guide_event.clone(),
                        second: fixture.event.clone(),
                        authority: LinkAuthority::FixtureAlias(fixture.identity.clone()),
                        revision: proof.dismissal.revision.clone(),
                    })
                });
        }
    }
    for alias in guide_aliases.into_values().flatten() {
        originals.entry(alias.first.clone()).or_default();
        verified.push(alias);
    }
    let originals: Vec<_> = originals
        .into_iter()
        .map(|(key, persisted_at)| EventRecord { key, persisted_at })
        .collect();
    let links = EventLinks::from_verified(&originals, &verified);
    let mut events: BTreeMap<_, _> = std::mem::take(&mut snapshot.events)
        .into_iter()
        .map(|event| (event.key.clone(), event))
        .collect();
    let local_events: BTreeSet<_> = events.keys().cloned().collect();
    let fresh: BTreeSet<_> = fixtures
        .fresh_records()
        .map(|record| record.identity.clone())
        .collect();
    for record in fixtures.fresh_records() {
        let event = &record.event;
        let key = match links.canonical(&event.key) {
            Some(key) if key != &event.key => {
                if !published_mappings.contains_key(&(record.identity.clone(), key.clone())) {
                    continue;
                }
                key
            }
            _ if !local_events.contains(&event.key) => &event.key,
            _ => continue,
        };
        if let Some(interval) = event.interval {
            snapshot
                .reminder_fixtures
                .insert(key.clone(), (interval, event.status));
        }
        for offer in &record.broadcasts {
            let networks = snapshot.broadcast_networks.entry(key.clone()).or_default();
            if !networks
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&offer.network))
            {
                networks.push(offer.network.clone());
            }
        }
    }
    for record in fixtures.records {
        let fixture_event = &record.event;
        let artwork_observation = match fixtures.coverage.get(&fixture_event.league) {
            Some(Complete | Partial) if !fixtures.retained_artwork.contains(&record.identity) => {
                Some(TeamLogoObservation::Current)
            }
            Some(Complete | Partial | Stale) => Some(TeamLogoObservation::Retained),
            _ => None,
        };
        let canonical = links
            .canonical(&fixture_event.key)
            .unwrap_or(&fixture_event.key);
        if let Some(local) = events.get_mut(canonical) {
            // An equal opaque key alone cannot join provider and lineup data.
            if canonical == &fixture_event.key {
                continue;
            }
            if let Some(mapping) =
                published_mappings.get(&(record.identity.clone(), canonical.clone()))
            {
                local.interval = fixture_event.interval.or(local.interval);
                local.status = fixture_event.status;
                if let Some(end) = record.completed_at {
                    snapshot.fixture_completions.insert(canonical.clone(), end);
                }
                let sides = mapped_sides(&record, mapping, local.matchup(&[]));
                local.scores = sides.and_then(|[left, right]| {
                    left.score
                        .zip(right.score)
                        .map(|(left, right)| [left, right])
                });
                if let Some([left, right]) = sides {
                    let roles = [left.role, right.role];
                    if roles != [VenueRole::Unspecified; 2] {
                        snapshot.venue_roles.insert(canonical.clone(), roles);
                    }
                    for (team, side) in local.participants.iter_mut().zip([left, right]) {
                        if team.short_name.is_none() {
                            team.short_name.clone_from(&side.team.short_name);
                        }
                    }
                }
                if let Some(observation) = artwork_observation {
                    publish_team_logos(
                        &mut snapshot.team_logos,
                        &record,
                        Some(mapping),
                        observation,
                    );
                }
                snapshot.fixture_events.insert(canonical.clone());
                if fresh.contains(&record.identity) {
                    snapshot.fresh_fixture_events.insert(canonical.clone());
                }
                snapshot
                    .search
                    .entry(canonical.clone())
                    .or_default()
                    .extend(directory::alias_words(
                        &fixture_event.league,
                        &fixture_event.participants,
                    ));
            }
        } else {
            if let Some(end) = record.completed_at {
                snapshot
                    .fixture_completions
                    .insert(fixture_event.key.clone(), end);
            }
            if let Some(observation) = artwork_observation {
                publish_team_logos(&mut snapshot.team_logos, &record, None, observation);
            }
            if let Some(label) = record.event_label {
                let mut words =
                    directory::alias_words(&fixture_event.league, &fixture_event.participants);
                words.extend(iptv_search::tokens(&label));
                snapshot.search.insert(fixture_event.key.clone(), words);
                snapshot
                    .fixture_event_labels
                    .insert(fixture_event.key.clone(), label);
            }
            snapshot.fixture_events.insert(fixture_event.key.clone());
            if fresh.contains(&record.identity) {
                snapshot
                    .fresh_fixture_events
                    .insert(fixture_event.key.clone());
            }
            if let Ok(roles) = record.roles.as_slice().try_into() {
                snapshot
                    .venue_roles
                    .insert(fixture_event.key.clone(), roles);
            }
            events.insert(fixture_event.key.clone(), record.event);
        }
    }
    for option in &mut snapshot.options {
        let Some(canonical) = links
            .canonical(&option.option.event)
            .filter(|key| **key != option.option.event)
        else {
            continue;
        };
        option.display_under(canonical);
    }
    let mut published_hints = BTreeSet::new();
    for (original, mut hint) in hints {
        if let Some(canonical) = links.canonical(&hint.option.event) {
            hint.option.event = canonical.clone();
        }
        if !snapshot.options.iter().any(|choice| {
            choice.option.event == hint.option.event && choice.option.channel == hint.option.channel
        }) {
            snapshot.options.push(hint);
        }
        published_hints.insert(original);
    }
    // The scheduled game already carries these channel-name hints.
    snapshot
        .options
        .retain(|choice| !published_hints.contains(&choice.option.event));
    for (key, mut event) in events {
        let selected = links.canonical(&key).unwrap_or(&key);
        if selected != &key || published_hints.contains(&key) {
            continue;
        }
        // Local proof keeps the original listing order for existing approvals.
        // Only the published home-first view may change the order of those slots.
        let order = matchup_for(&event.league.0).display_order;
        if order == MatchupOrder::HomeFirst
            && local_events.contains(&key)
            && let [left, right] = event.matchup(&[]).teams()
            && Matchup::reverse_for_display(
                order,
                [&left.key, &right.key],
                snapshot.venue_roles.get(&key).copied().unwrap_or_default(),
            )
        {
            event.participants.swap(0, 1);
            if let Some(scores) = &mut event.scores {
                scores.swap(0, 1);
            }
            if let Some(roles) = snapshot.venue_roles.get_mut(&key) {
                roles.swap(0, 1);
            }
        }
        snapshot
            .search
            .entry(key)
            .or_insert_with(|| directory::alias_words(&event.league, &event.participants));
        snapshot.events.push(event);
    }
    let mut aliases = display::consolidate(snapshot);
    // A directly matched fixture can replace a guide occurrence before the
    // overlap pass sees it. Retain the old key for existing game preferences.
    let mut previous = BTreeMap::new();
    for choice in &snapshot.options {
        if let Ok(proof) = choice.proof()
            && proof.initially_confirmed
            && let Some(key) = &proof.prior_matchup
            && key != &choice.option.event
            && links.canonical(key).is_none()
        {
            let target = &choice.option.event;
            previous
                .entry(key.clone())
                .and_modify(|seen| {
                    if *seen != Some(target) {
                        *seen = None;
                    }
                })
                .or_insert(Some(target));
        }
    }
    aliases.extend(
        previous
            .into_iter()
            .filter_map(|(key, target)| Some((key, target?.clone()))),
    );
    let visible: BTreeSet<_> = snapshot.events.iter().map(|event| &event.key).collect();
    for (original, survivor) in std::mem::take(&mut snapshot.reminder_projections) {
        if links.canonical(&original).is_some() || aliases.contains_key(&original) {
            continue;
        }
        let survivor = links.canonical(&survivor).unwrap_or(&survivor);
        let survivor = aliases.get(survivor).unwrap_or(survivor);
        if visible.contains(survivor) {
            aliases.insert(original, survivor.clone());
        }
    }
    snapshot
        .options
        .sort_by(|left, right| super::local::rank(left).cmp(&super::local::rank(right)));
    snapshot.links = links.with_projection(aliases);
}

pub(super) fn finish_guide_candidates(snapshot: &mut SportsSnapshot, now: i64) {
    let channel_key = |channel: &iptv_core::live::Identity| {
        (
            channel.source,
            channel.incarnation.clone(),
            channel.channel.clone(),
        )
    };
    let mut verified_channels = BTreeMap::<_, Vec<_>>::new();
    let mut covered = BTreeSet::new();
    for choice in &snapshot.options {
        if choice.option.status == WatchStatus::Confirmed {
            let option = &choice.option;
            verified_channels
                .entry(channel_key(&option.channel))
                .or_default()
                .push(option.airing);
            if option.confirms_live(&option.event, now) {
                covered.insert(option.event.clone());
            }
        }
    }
    let finished: BTreeSet<_> = snapshot
        .events
        .iter()
        .filter(|event| {
            event.status == EventStatus::Final
                || (event.status == EventStatus::Scheduled
                    && event.interval.is_some_and(|interval| interval.end() <= now))
        })
        .map(|event| &event.key)
        .collect();
    snapshot.options.retain_mut(|choice| {
        if choice.guide_candidate_reason().is_none() {
            return true;
        }
        let option = &choice.option;
        if option.status != WatchStatus::Possible
            || !snapshot.fixture_events.contains(&option.event)
            // A verified linear listing says nothing about which channel keeps a replay.
            || (!finished.contains(&option.event) && covered.contains(&option.event))
            || verified_channels
                .get(&channel_key(&option.channel))
                .is_some_and(|airings| airings.iter().any(|airing| airing.overlaps(option.airing)))
        {
            return false;
        }
        if finished.contains(&option.event)
            && let Some(proof) = &mut choice.proof
        {
            // Archive admission still needs the original exact listing evidence.
            proof.listing_hidden = true;
        }
        true
    });
}

type TeamMapping<'a> = [(&'a TeamKey, &'a str); 2];

fn publish_team_logos(
    catalog: &mut std::collections::HashMap<TeamKey, Vec<fixtures::TeamLogo>>,
    fixture: &fixtures::FixtureRecord,
    mapping: Option<&TeamMapping<'_>>,
    observation: fixtures::TeamLogoObservation,
) {
    use fixtures::{TeamLogo, TeamLogoSource};

    const MAX_CANDIDATES_PER_SOURCE: usize = 12;
    for (source, candidates) in [
        (TeamLogoSource::Scoreboard, &fixture.logos),
        (TeamLogoSource::Directory, &fixture.directory_logos),
    ] {
        for candidate in candidates {
            if !fixture
                .event
                .participants
                .iter()
                .any(|team| team.key == candidate.team)
            {
                continue;
            }
            let display_key = if let Some(mapping) = mapping {
                let Some((key, _)) = mapping
                    .iter()
                    .find(|(_, original)| *original == candidate.team.0)
                else {
                    continue;
                };
                *key
            } else {
                &candidate.team
            };
            // A verified link changes where art is displayed. The asset key
            // stays with the provider team when that link expires.
            let Some(logo) = TeamLogo::new(
                &fixture.identity.provider,
                candidate.clone(),
                source,
                observation,
            ) else {
                continue;
            };
            let marks = catalog.entry(display_key.clone()).or_default();
            if let Some(existing) = marks.iter_mut().find(|candidate| {
                candidate.source() == source && candidate.cache_identity() == logo.cache_identity()
            }) {
                if logo.has_current_metadata() {
                    *existing = logo;
                }
                continue;
            }
            if marks.iter().filter(|logo| logo.source() == source).count()
                < MAX_CANDIDATES_PER_SOURCE
            {
                marks.push(logo);
            } else if logo.has_current_metadata()
                && let Some(retained) = marks.iter_mut().rev().find(|candidate| {
                    candidate.source() == source && !candidate.has_current_metadata()
                })
            {
                *retained = logo;
            }
        }
    }
}

fn verified_mapping<'a>(
    record: &fixtures::FixtureRecord,
    option: &'a SportsOption,
    approval: &'a SportsFixtureApproval,
) -> Option<TeamMapping<'a>> {
    let proof = option.proof().ok()?;
    let kickoff = record.event.interval?.start();
    let aligned = if approval.review_revision == automatic::REVISION {
        matchup_for(&record.event.league.0)
            .timing
            .aligns(kickoff, proof.airing.start())
    } else {
        kickoff == proof.airing.start()
    };
    if matches!(
        record.event.status,
        EventStatus::Canceled | EventStatus::Postponed
    ) || record.event.league != proof.event.league
        || !aligned
    {
        return None;
    }
    let [first, second] = record.event.participants.as_slice() else {
        return None;
    };
    let [approved_first, approved_second] = &approval.fixture_teams;
    if !((first.key.0 == *approved_first && second.key.0 == *approved_second)
        || (first.key.0 == *approved_second && second.key.0 == *approved_first))
    {
        return None;
    }
    let [local_first, local_second] = proof.event.participants.as_slice() else {
        return None;
    };
    let mut mapping = [
        (&local_first.key, approved_first.as_str()),
        (&local_second.key, approved_second.as_str()),
    ];
    mapping.sort_unstable();
    Some(mapping)
}

fn mapped_sides<'a>(
    record: &'a fixtures::FixtureRecord,
    mapping: &TeamMapping<'_>,
    displayed: Matchup<'_>,
) -> Option<[iptv_core::sports::MatchupSide<'a>; 2]> {
    let sides = record.matchup().pair()?;
    let [left, right] = displayed.teams() else {
        return None;
    };
    let side = |key: &TeamKey| {
        let (_, fixture_team) = mapping.iter().find(|(local, _)| *local == key)?;
        sides
            .iter()
            .copied()
            .find(|side| side.team.key.0 == *fixture_team)
    };
    Some([side(&left.key)?, side(&right.key)?])
}

#[cfg(test)]
mod tests;
