//! Converts one accepted guide snapshot into local Sports events and exact choices.
use super::{
    FixtureProof, GuideCandidateReason, GuideCoverage, LocalProof, SportsOption, SportsSnapshot,
    directory,
    fixture_links::automatic,
    retrieval::{Match, NameEvidence, Retrieval},
};
use crate::inspection::{
    InspectionError, InspectionResult, SportsAiring, SportsChannel, SportsDismissal,
    SportsEvidence, sports_observation_key,
};
use iptv_core::live::Identity;
use iptv_core::sports::{
    Access, AiringIdentity, AiringKind, Event, EventKey, EventStatus, Evidence, Interval,
    StationTrust, TimingTrust, VenueRole, WatchOption, WatchStatus, classify,
    classify_fixture_airing_with_timing,
    leagues::{league, matchup_for},
    profile::{GuideGrammar, KickoffTiming},
};
use std::collections::BTreeMap;

pub(super) mod guide_cups;

const MAX_DISCOVERY: usize = 2_000;

pub(super) fn project_with_fixtures<E>(
    evidence: SportsEvidence,
    window: Interval,
    now: i64,
    retrieval: &Retrieval<'_>,
    league_enabled: impl Fn(&str) -> bool,
    mut dismissed: impl FnMut(&SportsDismissal) -> Result<bool, E>,
) -> Result<(SportsSnapshot, Vec<SportsChannel>, Vec<SportsOption>), E> {
    let coverage = if evidence.complete {
        GuideCoverage::Complete
    } else if evidence.stale {
        GuideCoverage::Stale
    } else {
        GuideCoverage::Unknown
    };
    let mut snapshot = SportsSnapshot {
        coverage,
        follows: evidence.follows.into(),
        ..Default::default()
    };
    let mut events = BTreeMap::new();
    let mut paused_choices = Vec::new();
    'airings: for airing in evidence.airings {
        let Some(airing_interval) = Interval::new(airing.from, airing.to) else {
            continue;
        };
        if let Some(cup) = guide_cups::Competition::find(&airing.title, &airing.category) {
            if league_enabled(cup.league.key) {
                cup.collect(
                    &airing,
                    airing_interval,
                    &snapshot.follows,
                    &mut snapshot.guide_cups,
                );
            }
            continue;
        }
        let local = from_guide(&airing, airing_interval, now);
        let guide_dismissal_key = local.as_ref().map(|(event, _, _)| {
            if event.participants.len() == 2
                && league(&event.league.0)
                    .and_then(|league| league.roster)
                    .is_some_and(|roster| roster.legacy_guide_dismissals)
            {
                // Keep the airing key used before the league had an exact team pair.
                listing_key(&airing, airing_interval)
            } else {
                event.key.clone()
            }
        });
        let found = retrieval.find_listing(
            &airing.title,
            airing.sub_title.as_deref(),
            &airing.category,
            airing.station_name.as_deref().unwrap_or_default(),
            airing.description.as_deref(),
            airing_interval,
        );
        let unnamed = if matches!(found, Match::Unknown) {
            retrieval.league_only_games(
                &airing.title,
                airing.sub_title.as_deref(),
                &airing.category,
                airing.description.as_deref(),
                airing.from,
            )
        } else {
            Vec::new()
        };
        let original = unnamed.is_empty().then_some(found);
        for found in original.into_iter().chain(
            unnamed
                .into_iter()
                .map(|record| Match::Unique(record, NameEvidence::LeagueOnly)),
        ) {
            let mut prior_matchup = None;
            let (event, kind, fixture, roles) = match found {
                Match::Unique(record, names) => {
                    let kind = fixture_airing_kind(&airing, names, Some(&record.event.league.0));
                    if matches!(
                        kind,
                        AiringKind::Replay | AiringKind::Studio | AiringKind::Placeholder
                    ) {
                        continue;
                    }
                    let ([first, second], Some(kickoff)) =
                        (record.matchup().teams(), record.event.interval)
                    else {
                        continue;
                    };
                    prior_matchup = local
                        .as_ref()
                        .filter(|(event, kind, _)| {
                            event.league == record.event.league
                                && *kind == AiringKind::FirstRun
                                && event.participants.len() == 2
                                && directory::matchup_teams(event)
                                    == directory::matchup_teams(&record.event)
                        })
                        .map(|(event, _, _)| event.key.clone());
                    let profile = matchup_for(&record.event.league.0);
                    let independent = local.as_ref().filter(|(event, local_kind, _)| {
                        names == NameEvidence::Title
                            && *local_kind == AiringKind::FirstRun
                            && kind == AiringKind::FirstRun
                            && automatic::applies(record)
                            && profile.timing.aligns(kickoff.start(), airing.from)
                            && automatic::same_pair(event, record)
                    });
                    let guide_event = independent
                        .filter(|_| profile.retain_provider_event)
                        .filter(|(event, local_kind, _)| {
                            decision(
                                event,
                                *local_kind,
                                &airing,
                                airing_interval,
                                Access::Eligible,
                                now,
                                None,
                            )
                            .status
                                == WatchStatus::Confirmed
                        })
                        .map(|(event, _, _)| event.key.clone());
                    let seasonal_provider = league(&record.event.league.0)
                        .and_then(|league| league.roster)
                        .is_some_and(|roster| roster.has_seasonal_provider_ids());
                    let use_guide = independent.is_some()
                        && !profile.retain_provider_event
                        && !seasonal_provider;
                    let proof = FixtureProof {
                        identity: record.identity.clone(),
                        event: record.event.key.clone(),
                        kickoff,
                        teams: [first.key.clone(), second.key.clone()],
                        names,
                        direct: !use_guide,
                        guide_event,
                        candidate: None,
                    };
                    // Keep the persisted linkage path for independently proven guide airings.
                    let (event, kind, roles) = local
                        .as_ref()
                        .filter(|_| use_guide)
                        .cloned()
                        .unwrap_or_else(|| {
                            (
                                record.event.clone(),
                                kind,
                                record.roles.as_slice().try_into().ok(),
                            )
                        });
                    (event, kind, Some(proof), roles)
                }
                // The fresh schedule already represents this slot as postponed.
                Match::Postponed => continue 'airings,
                Match::Abstain => {
                    let Some((event, _, roles)) = local.clone() else {
                        continue;
                    };
                    (event, AiringKind::Unknown, None, roles)
                }
                Match::Unknown => {
                    let Some((event, kind, roles)) = local.clone() else {
                        continue;
                    };
                    (event, kind, None, roles)
                }
            };
            let enabled = league_enabled(&event.league.0);
            if enabled {
                // Explicit paused leagues can otherwise fall through to a generic match.
                if directory::has_paused_competition(
                    &airing.title,
                    airing.sub_title.as_deref(),
                    &airing.category,
                    &league_enabled,
                ) {
                    continue;
                }
                if snapshot.options.len() >= MAX_DISCOVERY {
                    snapshot.coverage = GuideCoverage::Unknown;
                    break 'airings;
                }
                if fixture.as_ref().is_none_or(|proof| !proof.direct) {
                    let mut display = event.clone();
                    let mut displayed_roles = roles;
                    if fixture.is_none()
                        && let Some(record) = retrieval.delayed_display(
                            &airing.title,
                            airing.sub_title.as_deref(),
                            &airing.category,
                            airing.station_name.as_deref().unwrap_or_default(),
                            &event.league.0,
                            airing.from,
                        )
                    {
                        if display.participants.is_empty() {
                            display.participants.clone_from(&record.event.participants);
                            displayed_roles = record.roles.as_slice().try_into().ok();
                        } else if let Some([first, second]) = record.matchup().pair()
                            && let [left, right] = display.participants.as_slice()
                        {
                            let canonical = |team: &iptv_core::sports::Team| {
                                directory::roster_team_key(&display.league, team)
                            };
                            let aligned = canonical(first.team).zip(canonical(second.team));
                            if let Some((first_key, second_key)) = aligned {
                                if (&first_key, &second_key) == (&left.key, &right.key) {
                                    displayed_roles = Some([first.role, second.role]);
                                } else if (&second_key, &first_key) == (&left.key, &right.key) {
                                    displayed_roles = Some([second.role, first.role]);
                                }
                            }
                        }
                    }
                    insert(&mut events, &mut snapshot, display, displayed_roles);
                }
            } else if kind != AiringKind::FirstRun
                || event.participants.len() != 2
                || paused_choices.len() >= MAX_DISCOVERY
            {
                continue;
            }
            let dismissal = SportsDismissal {
                channel: airing.channel.clone(),
                source_incarnation: airing.source_incarnation.clone(),
                event: event.key.0.clone(),
                revision: airing.revision.clone(),
            };
            let prior_dismissal = guide_dismissal_key
                .as_ref()
                .filter(|guide_key| **guide_key != event.key)
                .map(|guide_key| SportsDismissal {
                    event: guide_key.0.clone(),
                    ..dismissal.clone()
                });
            let proof = LocalProof {
                dismissal,
                prior_dismissal,
                prior_matchup,
                title: airing.title.clone(),
                sub_title: airing.sub_title.clone(),
                category: airing.category.clone(),
                description: airing.description.clone(),
                station: airing.station_name.clone().unwrap_or_default(),
                window,
                airing: airing_interval,
                event,
                fixture,
                fresh_until: airing.fresh_until,
                initially_confirmed: false,
                listing_hidden: false,
                overlap_trimmed: airing.overlap_trimmed,
            };
            let timing = retrieval.timing(&proof.event.league.0);
            let Some(option) = option(kind, &airing, proof, now, timing, &mut dismissed)? else {
                continue;
            };
            if enabled {
                snapshot.options.push(option);
            } else if matches!(
                option.option.status,
                WatchStatus::Confirmed | WatchStatus::Restricted
            ) {
                // A paused airing can rule out a broadcaster hint for an enabled fixture.
                paused_choices.push(option);
            }
        }
    }
    for channel in evidence.channels.iter().filter(|channel| channel.unlisted) {
        // A channel label by itself can aid discovery when no listing is
        // published, but supplies no trustworthy date or broadcast window.
        let Some(listing) = directory::channel_listing(&channel.name) else {
            continue;
        };
        if !league_enabled(&listing.league.0) {
            continue;
        }
        if snapshot.options.len() >= MAX_DISCOVERY {
            snapshot.coverage = GuideCoverage::Unknown;
            break;
        }
        let key = EventKey(sports_observation_key([
            "slot-v1",
            channel.key.content.as_str(),
            &channel.source_incarnation,
            &channel.name,
        ]));
        let event = Event {
            key: key.clone(),
            league: listing.league,
            participants: listing.teams,
            interval: None,
            status: EventStatus::Unknown,
            scores: None,
        };
        snapshot.options.push(channel_hint(channel, key, window));
        insert(
            &mut events,
            &mut snapshot,
            event,
            guide_roles(listing.has_venue_order),
        );
    }
    snapshot.events = events.into_values().collect();
    snapshot.events.sort_by(|a, b| {
        (a.interval.is_none(), a.interval, &a.key).cmp(&(b.interval.is_none(), b.interval, &b.key))
    });
    snapshot.options.sort_by(|a, b| rank(a).cmp(&rank(b)));
    snapshot.search = snapshot
        .events
        .iter()
        .map(|event| {
            (
                event.key.clone(),
                directory::alias_words(&event.league, &event.participants),
            )
        })
        .collect();
    Ok((snapshot, evidence.channels, paused_choices))
}

pub(super) fn channel_hint(
    channel: &SportsChannel,
    event: EventKey,
    airing: Interval,
) -> SportsOption {
    SportsOption {
        option: WatchOption {
            event,
            channel: Identity {
                source: channel.key.source.0,
                incarnation: channel.source_incarnation.clone(),
                channel: channel.key.content.as_str().to_owned(),
            },
            airing,
            revision: String::new(),
            name: channel.name.to_owned(),
            status: WatchStatus::Possible,
        },
        source_name: channel.source_name.clone(),
        canonical: None,
        proof: None,
    }
}

pub(super) fn rank(option: &SportsOption) -> (&EventKey, u8, &str, i64, &str) {
    let value = &option.option;
    let status = match value.status {
        WatchStatus::Confirmed => 0,
        WatchStatus::Possible => 1,
        WatchStatus::Stale => 2,
        WatchStatus::Restricted => 3,
    };
    (
        &value.event,
        status,
        option.source_name(),
        value.channel.source,
        &value.channel.channel,
    )
}

fn insert(
    events: &mut BTreeMap<EventKey, Event>,
    snapshot: &mut SportsSnapshot,
    event: Event,
    roles: Option<[VenueRole; 2]>,
) {
    // Same kickoff across verified feeds with distinct broadcast ends: fold
    // the display extent deterministically. Watch retains each actual end.
    let key = event.key.clone();
    if events
        .get(&key)
        .is_some_and(|existing| existing.interval >= event.interval)
    {
        return;
    }
    if let Some(roles) = roles {
        snapshot.venue_roles.insert(key.clone(), roles);
    } else {
        snapshot.venue_roles.remove(&key);
    }
    events.insert(key, event);
}

fn is_placeholder(airing: &SportsAiring) -> bool {
    let title = iptv_search::fold(&airing.title);
    let same_title = |name: &str| title == iptv_search::fold(name);
    same_title(&airing.channel_name) || airing.station_name.as_deref().is_some_and(same_title)
}

pub(super) fn fixture_airing_kind(
    airing: &SportsAiring,
    names: NameEvidence,
    league: Option<&str>,
) -> AiringKind {
    let category = iptv_search::fold(&airing.category);
    let (title, grammar) = if let Some(league) = league {
        let grammar = matchup_for(league).grammar;
        (directory::fold_matchup(&airing.title, grammar), grammar)
    } else {
        directory::scoped_title(&airing.title, &category)
    };
    if league.is_some_and(|key| directory::excludes_competition(key, &title, &category, grammar)) {
        return AiringKind::Unknown;
    }
    let kind = directory::listing_kind(&title, &category, airing.broadcast, grammar);
    if is_placeholder(airing) {
        AiringKind::Placeholder
    } else if let Some(excluded) = airing
        .sub_title
        .as_deref()
        .and_then(|subtitle| directory::subtitle_exclusion(subtitle, grammar))
    {
        excluded
    } else if matches!(kind, AiringKind::Unknown | AiringKind::FirstRun) {
        let first_run = match names {
            NameEvidence::Title | NameEvidence::Subtitle => true,
            NameEvidence::Description => airing.broadcast == iptv_epg::Broadcast::Live,
            NameEvidence::ScopedDescription => kind == AiringKind::FirstRun,
            NameEvidence::LeagueOnly => false,
        };
        if !first_run || directory::lists_multiple_games(&airing.title, airing.sub_title.as_deref())
        {
            AiringKind::Unknown
        } else {
            AiringKind::FirstRun
        }
    } else {
        kind
    }
}

fn from_guide(
    airing: &SportsAiring,
    interval: Interval,
    now: i64,
) -> Option<(Event, AiringKind, Option<[VenueRole; 2]>)> {
    let listing = directory::parse(&airing.title, &airing.category, airing.broadcast)?;
    let grammar = matchup_for(&listing.league.0).grammar;
    if airing
        .sub_title
        .as_deref()
        .and_then(|subtitle| directory::subtitle_exclusion(subtitle, grammar))
        .is_some()
    {
        return None;
    }
    if matches!(
        listing.kind,
        AiringKind::Replay | AiringKind::Studio | AiringKind::Placeholder
    ) {
        return None;
    }
    let kind = if is_placeholder(airing) {
        AiringKind::Placeholder
    } else {
        listing.kind
    };
    let key = event_key(airing, &listing, kind, interval);
    let nominal = directory::nominal_interval(&listing.league, interval.start())?;
    let status = if interval.contains(now) {
        EventStatus::Live
    } else if now >= interval.end() {
        // This is the scheduled broadcast state. The guide does not infer a score or result.
        EventStatus::Final
    } else {
        EventStatus::Scheduled
    };
    Some((
        Event {
            key,
            league: listing.league,
            participants: listing.teams,
            interval: Some(nominal),
            status,
            scores: None,
        },
        kind,
        guide_roles(listing.has_venue_order),
    ))
}

fn guide_roles(known: bool) -> Option<[VenueRole; 2]> {
    known.then_some([VenueRole::Away, VenueRole::Home])
}

fn event_key(
    airing: &SportsAiring,
    listing: &directory::Listing,
    kind: AiringKind,
    interval: Interval,
) -> EventKey {
    if kind == AiringKind::FirstRun
        && station_trusted(airing, matchup_for(&listing.league.0).grammar)
        && airing.explicit_end
        && league(&listing.league.0).is_some_and(|league| league.supports_exact_team_identity())
        && let [left, right] = listing.teams.as_slice()
    {
        // A league's exact canonical pair with exactly the same kickoff has
        // one fixture in the enabled league. A time shift or an unrecognized
        // team pair must never associate one airing's identity with another.
        // Retain the guide event keys that predate the change in the ESPN team namespace.
        let left_legacy = left.key.legacy_college_football();
        let right_legacy = right.key.legacy_college_football();
        let mut teams = [
            left_legacy.as_deref().unwrap_or(&left.key.0),
            right_legacy.as_deref().unwrap_or(&right.key.0),
        ];
        teams.sort_unstable();
        let start = interval.start().to_string();
        EventKey(sports_observation_key([
            "fixture-v1",
            &listing.league.0,
            teams[0],
            teams[1],
            &start,
        ]))
    } else {
        listing_key(airing, interval)
    }
}

fn listing_key(airing: &SportsAiring, interval: Interval) -> EventKey {
    EventKey(sports_observation_key([
        "listing-v1",
        &airing.source_incarnation,
        airing.channel.content.as_str(),
        &airing.title,
        &interval.start().to_string(),
    ]))
}

fn decision(
    event: &Event,
    kind: AiringKind,
    airing: &SportsAiring,
    window: Interval,
    access: Access,
    now: i64,
    timing: Option<KickoffTiming>,
) -> WatchOption {
    let identity = match event.participants.as_slice() {
        [first, second] => AiringIdentity::Participants {
            league: event.league.clone(),
            teams: [first.key.clone(), second.key.clone()],
        },
        _ => AiringIdentity::Unknown,
    };
    let mut evidence = Evidence {
        option: WatchOption {
            event: event.key.clone(),
            channel: Identity {
                source: airing.channel.source.0,
                incarnation: airing.source_incarnation.clone(),
                channel: airing.channel.content.to_string(),
            },
            airing: window,
            revision: airing.revision.clone(),
            name: airing.channel_name.clone(),
            status: WatchStatus::Possible,
        },
        station: if station_trusted(airing, matchup_for(&event.league.0).grammar) {
            StationTrust::Verified
        } else {
            StationTrust::Uncertain
        },
        identity,
        kind,
        timing: if airing.explicit_end {
            TimingTrust::Verified
        } else {
            TimingTrust::Inferred
        },
        fresh_until: airing.fresh_until,
        access,
    };
    evidence.option.status = match timing {
        Some(timing) => classify_fixture_airing_with_timing(event, &evidence, now, timing),
        None => classify(event, &evidence, now),
    };
    evidence.option
}

fn station_trusted(airing: &SportsAiring, grammar: &GuideGrammar) -> bool {
    airing.station_verified
        && airing
            .station_name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty() && !shifted_edition(name, grammar))
}

pub(super) fn shifted_edition(name: &str, grammar: &GuideGrammar) -> bool {
    let words = iptv_search::tokens(name);
    words
        .windows(2)
        .any(|pair| pair[0] == grammar.numbered_shift_marker && pair[1].parse::<u8>().is_ok())
        || words
            .iter()
            .any(|word| grammar.shifted_station_words.contains(&word.as_str()))
}

fn option<E>(
    kind: AiringKind,
    airing: &SportsAiring,
    mut proof: LocalProof,
    now: i64,
    timing: KickoffTiming,
    mut dismissed: impl FnMut(&SportsDismissal) -> Result<bool, E>,
) -> Result<Option<SportsOption>, E> {
    let classification_timing = proof
        .fixture
        .as_ref()
        .is_some_and(|fixture| fixture.direct)
        .then_some(timing);
    let mut option = decision(
        &proof.event,
        kind,
        airing,
        proof.airing,
        Access::Eligible,
        now,
        classification_timing,
    );
    let profile = matchup_for(&proof.event.league.0);
    if option.status == WatchStatus::Possible
        && let Some(fixture) = proof.fixture.as_mut()
        && (fixture.names == NameEvidence::LeagueOnly || profile.allow_named_guide_candidates)
    {
        let kickoff = fixture.kickoff.start();
        let before_allowance = airing.from < kickoff
            && !timing.aligns_airing(kickoff, airing.from, Some(proof.airing));
        if directory::excludes_competition(
            &proof.event.league.0,
            &directory::fold_matchup(&airing.title, profile.grammar),
            &iptv_search::fold(&airing.category),
            profile.grammar,
        ) || shifted_edition(&airing.channel_name, profile.grammar)
            || airing
                .station_name
                .as_deref()
                .is_some_and(|station| shifted_edition(station, profile.grammar))
            || directory::lists_multiple_games(&airing.title, airing.sub_title.as_deref())
            || (before_allowance && !proof.airing.contains(kickoff))
        {
            return Ok(None);
        }
        fixture.candidate = Some(if fixture.names == NameEvidence::LeagueOnly {
            GuideCandidateReason::LeagueOnly
        } else if before_allowance {
            GuideCandidateReason::StartsTooEarly
        } else {
            GuideCandidateReason::UnverifiedAiring
        });
    }
    proof.initially_confirmed = option.status == WatchStatus::Confirmed;
    for identity in proof.dismissals() {
        if dismissed(identity)? {
            option.status = WatchStatus::Restricted;
            break;
        }
    }
    Ok(Some(SportsOption {
        option,
        source_name: airing.source_name.clone(),
        canonical: None,
        proof: Some(proof),
    }))
}

pub(super) fn recheck(
    evidence: SportsEvidence,
    proof: &LocalProof,
    now: i64,
    dismissed: bool,
    timing: KickoffTiming,
    candidate_archive: bool,
) -> InspectionResult<i64> {
    let subject = &proof.dismissal.channel;
    let Some(airing) = evidence.airings.into_iter().find(|airing| {
        &airing.channel == subject
            && airing.source_incarnation == proof.dismissal.source_incarnation
            && airing.revision == proof.dismissal.revision
            && airing.from == proof.airing.start()
            && airing.to == proof.airing.end()
            && airing.title == proof.title
            && airing.sub_title == proof.sub_title
            && proof.fixture.as_ref().is_none_or(|fixture| {
                !fixture.names.uses_description() || airing.description == proof.description
            })
    }) else {
        return Err(InspectionError::StaleEvidence);
    };
    let access = if dismissed {
        Access::Restricted
    } else {
        Access::Eligible
    };
    let value = if let Some(fixture) = proof.fixture.as_ref().filter(|fixture| fixture.direct) {
        let kind = fixture_airing_kind(&airing, fixture.names, Some(&proof.event.league.0));
        decision(
            &proof.event,
            kind,
            &airing,
            proof.airing,
            access,
            now,
            Some(timing),
        )
    } else {
        let Some((event, kind, _)) = from_guide(&airing, proof.airing, now)
            .filter(|(event, _, _)| event.key == proof.event.key)
        else {
            return Err(InspectionError::StaleEvidence);
        };
        decision(&event, kind, &airing, proof.airing, access, now, None)
    };
    if (value.status == WatchStatus::Confirmed
        || candidate_archive && value.status == WatchStatus::Possible)
        && let Some(until) = airing.fresh_until
    {
        Ok(until)
    } else {
        Err(if dismissed {
            InspectionError::PermissionDenied
        } else {
            InspectionError::StaleEvidence
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspection::ChannelRef;
    use iptv_epg::Broadcast;
    use iptv_library::SourceId;
    use iptv_providers::ContentId;

    #[test]
    fn nfl_airings_share_identity_only_with_verified_teams_and_exact_kickoff() {
        const START: i64 = 1_800_000_000;
        let mut airing = SportsAiring {
            channel: ChannelRef {
                source: SourceId(1),
                content: ContentId::from_stored("generated-first"),
            },
            source_incarnation: "generated-source-one".into(),
            source_name: "Generated lineup".into(),
            channel_name: "Generated station".into(),
            station_name: Some("Generated station".into()),
            station: None,
            station_verified: true,
            from: START,
            to: START + 240 * 60,
            sub_title: None,
            title: "NFL: Ridgefield at High Plains".into(),
            description: None,
            category: "NFL".into(),
            explicit_end: true,
            overlap_trimmed: false,
            broadcast: Broadcast::Live,
            fresh_until: Some(START + 360 * 60),
            revision: "generated-revision".into(),
        };
        let event = |airing: &SportsAiring| {
            let interval = Interval::new(airing.from, airing.to).unwrap();
            from_guide(airing, interval, START).unwrap().0
        };
        let first = event(&airing);
        assert_eq!(first.interval.unwrap().duration(), 180 * 60);

        airing.channel.source = SourceId(2);
        airing.channel.content = ContentId::from_stored("generated-second");
        airing.source_incarnation = "generated-source-two".into();
        airing.title = "NFL: High Plains vs Ridgefield".into();
        assert_eq!(event(&airing).key, first.key);

        airing.from += 1;
        assert_ne!(event(&airing).key, first.key);
        airing.from = START;
        airing.station_verified = false;
        assert_ne!(event(&airing).key, first.key);
    }
}
