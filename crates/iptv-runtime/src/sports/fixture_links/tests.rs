use super::*;
use crate::inspection::{ChannelRef, SportsDismissal};
use crate::sports::{FixtureProof, LocalProof, WatchOption, retrieval::NameEvidence};
use iptv_core::live::Identity;
use iptv_core::sports::{Event, EventKey, Interval, LeagueKey, WatchStatus};
use iptv_library::SourceId;
use iptv_providers::ContentId;

fn logo(team: &str, file: &str, variant: Option<&str>) -> fixtures::LogoCandidate {
    fixtures::LogoCandidate {
        team: TeamKey(team.into()),
        href: format!("https://art.synthetic.invalid/{file}"),
        variant: variant.map(str::to_owned),
    }
}

fn team(key: &str) -> Team {
    Team {
        key: TeamKey(key.into()),
        name: key.into(),
        initials: String::new(),
        short_name: None,
    }
}

fn game(key: &str, teams: [&str; 2]) -> Event {
    Event {
        key: EventKey(key.into()),
        league: LeagueKey("generated-league".into()),
        participants: teams.map(team).into(),
        interval: Interval::new(10_000, 20_000),
        status: EventStatus::Live,
        scores: None,
    }
}

fn option(channel: &str, event: Event) -> SportsOption {
    let interval = event.interval.unwrap();
    let option = WatchOption {
        event: event.key.clone(),
        channel: Identity {
            source: 1,
            incarnation: "generated-incarnation".into(),
            channel: channel.into(),
        },
        name: channel.into(),
        airing: interval,
        revision: "generated-airing".into(),
        status: WatchStatus::Confirmed,
    };
    SportsOption {
        proof: Some(LocalProof {
            dismissal: SportsDismissal {
                channel: ChannelRef {
                    source: SourceId(option.channel.source),
                    content: ContentId::from_stored(channel),
                },
                source_incarnation: option.channel.incarnation.clone(),
                event: event.key.0.clone(),
                revision: option.revision.clone(),
            },
            prior_dismissal: None,
            prior_matchup: None,
            category: String::new(),
            description: None,
            station: String::new(),
            window: interval,
            title: String::new(),
            sub_title: None,
            airing: interval,
            event,
            fixture: None,
            fresh_until: Some(25_000),
            initially_confirmed: true,
            listing_hidden: false,
            overlap_trimmed: false,
        }),
        option,
        source_name: "Generated lineup".into(),
        canonical: None,
    }
}

#[test]
fn fixture_replay_uses_the_known_kickoff_only_inside_the_available_programme() {
    let kickoff = 10_000;
    for (league, from, to, now, expected) in [
        ("premier-league", 6_400, 17_200, 16_000, 3_600),
        ("premier-league", 10_300, 18_000, 16_000, 0),
        ("premier-league", 6_400, 10_000, 16_000, 0),
        ("premier-league", 6_400, 17_200, 9_999, 0),
        ("nfl", 6_400, 17_200, 16_000, 0),
    ] {
        let mut fixture = game("generated-archive", ["team-a", "team-b"]);
        fixture.league = LeagueKey(league.into());
        let mut choice = option("Generated archive station", fixture);
        let airing = Interval::new(from, to).unwrap();
        let proof = choice.proof.as_mut().unwrap();
        assert_eq!(proof.event.interval.unwrap().start(), kickoff);
        proof.airing = airing;
        choice.option.airing = airing;
        assert_eq!(
            choice.replay_offset(now),
            expected,
            "{league} {from} {to} {now}"
        );
    }
}

#[test]
fn display_groups_nonoverlapping_listings_only_within_league_timing() {
    for league in ["nfl", "premier-league"] {
        for (offset, expected_count) in [(10, 1), (59, 2)] {
            let start = 10_000;
            let later = start + offset * 60;
            let mut early = game("generated-early", ["team-a", "team-b"]);
            early.league = LeagueKey(league.into());
            early.interval = Interval::new(start, start + 5 * 60);
            let mut late = game("generated-late", ["team-b", "team-a"]);
            late.league = early.league.clone();
            late.interval = Interval::new(later, later + 5 * 60);
            let mut snapshot = SportsSnapshot {
                options: vec![
                    option("generated-later-channel", late.clone()),
                    option("generated-earlier-channel", early.clone()),
                ],
                events: vec![late.clone(), early.clone()],
                ..Default::default()
            };
            let aliases = display::consolidate(&mut snapshot);
            assert_eq!(snapshot.events.len(), expected_count, "{league}, {offset}");
            assert_eq!(
                aliases.get(&late.key),
                (expected_count == 1).then_some(&early.key)
            );
        }
    }
}

#[test]
fn display_enriches_a_partial_matchup_with_ordered_venue_roles() {
    let mut partial = game("generated-partial", ["team-a", "team-b"]);
    partial.participants.truncate(1);
    let mut complete = game("generated-complete", ["team-b", "team-a"]);
    complete.interval = Interval::new(11_000, 20_000);
    let roles = [VenueRole::Home, VenueRole::Away];
    let mut snapshot = SportsSnapshot {
        events: vec![partial.clone(), complete.clone()],
        venue_roles: [(complete.key.clone(), roles)].into(),
        ..Default::default()
    };

    let aliases = display::consolidate(&mut snapshot);
    assert_eq!(aliases.get(&complete.key), Some(&partial.key));
    assert_eq!(snapshot.events[0].participants, complete.participants);
    assert_eq!(snapshot.venue_roles(&partial.key), roles);
    assert!(snapshot.venue_roles(&complete.key).is_empty());
}

#[test]
fn replay_kickoff_prefers_the_fixture_to_the_listing_start() {
    let mut choice = option(
        "generated-primary",
        game("generated-local", ["local-a", "local-b"]),
    );
    let fixture = artwork_fixture("generated-fixture", Vec::new(), Vec::new());
    assert_eq!(choice.kickoff(), Some(10_000));
    choice.proof.as_mut().unwrap().fixture = Some(FixtureProof {
        identity: fixture.identity,
        event: fixture.event.key,
        kickoff: Interval::new(10_300, 20_000).unwrap(),
        teams: [TeamKey("local-a".into()), TeamKey("local-b".into())],
        names: NameEvidence::Title,
        direct: true,
        guide_event: None,
        candidate: None,
    });

    assert_eq!(choice.option.airing.start(), 10_000);
    assert_eq!(choice.kickoff(), Some(10_300));
}

#[test]
fn reversed_local_feeds_keep_scores_bound_to_team_identity() {
    let shown = game("generated-local", ["local-a", "local-b"]);
    let reversed = game("generated-local", ["local-b", "local-a"]);
    let primary = option("generated-primary", shown.clone());
    let alternate = option("generated-alternate", reversed);
    let identity = FixtureRef {
        provider: "generated-provider".into(),
        sport: "generated-sport".into(),
        league: "generated-league".into(),
        event: "generated-upstream".into(),
    };
    let mut imported = game("generated-fixture", ["fixture-a", "fixture-b"]);
    imported.scores = Some([23, 17]);
    let fixture = fixtures::FixtureRecord {
        identity: identity.clone(),
        event: imported,
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: Vec::new(),
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: vec![logo("fixture-a", "first.png", None)],
        directory_logos: Vec::new(),
        completed_at: None,
    };
    let reviewed = |local, remote: [&str; 2]| {
        FixtureLinkApproval::new(
            identity.clone(),
            local,
            remote.map(|key| TeamKey(key.into())),
            "generated-review".into(),
        )
        .unwrap()
        .row
    };
    let projected = |alternate_review, coverage| {
        let mut snapshot = SportsSnapshot {
            events: vec![shown.clone()],
            options: vec![primary.clone(), alternate.clone()],
            fixture_approvals: vec![
                reviewed(&primary, ["fixture-a", "fixture-b"]),
                reviewed(&alternate, alternate_review),
            ],
            ..SportsSnapshot::default()
        };
        project(
            &mut snapshot,
            fixtures::Observations::collect([(
                LeagueKey("generated-league".into()),
                fixtures::FixtureSnapshot {
                    records: vec![fixture.clone()],
                    coverage,
                    covered_interval: None,
                    observed_at: Some(11_000),
                },
            )]),
            11_000,
        );
        snapshot
    };

    let accepted = projected(
        ["fixture-b", "fixture-a"],
        fixtures::FixtureCoverage::Complete,
    );
    assert_eq!(accepted.events.len(), 1);
    assert_eq!(accepted.events[0].key, shown.key);
    assert_eq!(accepted.events[0].scores, Some([23, 17]));
    assert_eq!(
        accepted
            .team_logos(&TeamKey("local-a".into()), true)
            .count(),
        1
    );
    assert_eq!(
        accepted
            .team_logos(&TeamKey("fixture-a".into()), true)
            .count(),
        0
    );

    #[cfg(feature = "native")]
    {
        let stale = projected(["fixture-b", "fixture-a"], fixtures::FixtureCoverage::Stale);
        let current = accepted
            .team_logos(&TeamKey("local-a".into()), true)
            .next()
            .unwrap();
        let retained = stale
            .team_logos(&TeamKey("fixture-a".into()), true)
            .next()
            .unwrap();
        assert!(current.has_current_metadata());
        assert!(!retained.has_current_metadata());
        fixtures::assert_retained_logo_cache_reuse(current, retained);
    }

    let contradictory = projected(
        ["fixture-a", "fixture-b"],
        fixtures::FixtureCoverage::Complete,
    );
    assert_eq!(contradictory.events.len(), 2);
    let local = contradictory
        .events
        .iter()
        .find(|event| event.key == shown.key)
        .unwrap();
    assert_eq!(local.scores, None);
    assert_eq!(
        contradictory
            .team_logos(&TeamKey("local-a".into()), true)
            .count(),
        0
    );
    assert_eq!(
        contradictory
            .team_logos(&TeamKey("fixture-a".into()), true)
            .count(),
        1
    );
}

fn artwork_fixture(
    event: &str,
    logos: Vec<fixtures::LogoCandidate>,
    directory_logos: Vec<fixtures::LogoCandidate>,
) -> fixtures::FixtureRecord {
    fixtures::FixtureRecord {
        identity: FixtureRef {
            provider: "generated-provider".into(),
            sport: "generated-sport".into(),
            league: "generated-league".into(),
            event: event.into(),
        },
        event: game(event, ["local-a", "local-b"]),
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: Vec::new(),
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos,
        directory_logos,
        completed_at: None,
    }
}

#[test]
fn fixture_projection_keeps_known_matchup_order_and_declines_to_guess_roles() {
    use VenueRole::{Away, Home, Neutral, Unspecified};

    let guide = game("generated-guide", ["guide-a", "guide-b"]);
    for (roles, order) in [
        ([Away, Home], Some(MatchupOrder::AwayFirst)),
        ([Home, Away], Some(MatchupOrder::HomeFirst)),
        ([Home, Unspecified], None),
        ([Home, Home], None),
        ([Neutral; 2], None),
    ] {
        let mut fixture = artwork_fixture("generated-fixture", Vec::new(), Vec::new());
        fixture.roles = roles.into();
        let key = fixture.event.key.clone();
        let mut snapshot = SportsSnapshot {
            events: vec![guide.clone()],
            ..SportsSnapshot::default()
        };
        project(
            &mut snapshot,
            fixtures::Observations {
                records: vec![fixture],
                ..fixtures::Observations::default()
            },
            10_001,
        );
        let projected = snapshot
            .events
            .iter()
            .find(|event| event.key == key)
            .unwrap();
        assert_eq!(
            projected.matchup(snapshot.venue_roles(&key)).venue_order(),
            order
        );
        let projected_guide = snapshot
            .events
            .iter()
            .find(|event| event.key == guide.key)
            .expect("the independent guide game is still visible");
        assert_eq!(
            projected_guide
                .matchup(snapshot.venue_roles(&guide.key))
                .venue_order(),
            None
        );
    }
}

#[test]
fn team_artwork_prefers_the_scoreboard_and_usable_variants_across_records() {
    let earlier = artwork_fixture(
        "generated-earlier",
        vec![logo("wrong-team", "wrong.png", None)],
        vec![
            logo("local-a", "directory-dark.png", Some("dark")),
            logo("local-a", "score-neutral.png", None),
            logo("local-a", "directory.png", None),
        ],
    );
    let later = artwork_fixture(
        "generated-later",
        vec![
            logo("local-a", "score-light.png", Some("light")),
            logo("local-a", "score-neutral.png", None),
            logo("local-a", "score-dark.png", Some("dark")),
            logo("local-a", "signed.png?private=value", None),
        ],
        Vec::new(),
    );
    let mut snapshot = SportsSnapshot::default();
    project(
        &mut snapshot,
        fixtures::Observations::collect([(
            LeagueKey("generated-league".into()),
            fixtures::FixtureSnapshot {
                records: vec![earlier.clone(), later.clone()],
                coverage: fixtures::FixtureCoverage::Partial,
                covered_interval: None,
                observed_at: Some(11_000),
            },
        )]),
        11_000,
    );
    let paths = |dark| {
        snapshot
            .team_logos(&TeamKey("local-a".into()), dark)
            .map(|logo| logo.cache_identity().1.href.rsplit('/').next().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        paths(true),
        [
            "score-dark.png",
            "score-neutral.png",
            "directory-dark.png",
            "directory.png"
        ]
    );
    assert_eq!(
        paths(false),
        ["score-light.png", "score-neutral.png", "directory.png"]
    );
    assert_eq!(
        snapshot
            .team_logos(&TeamKey("wrong-team".into()), true)
            .count(),
        0
    );
    let stale_records = [earlier, later];
    let mut stale = SportsSnapshot::default();
    project(
        &mut stale,
        fixtures::Observations::collect([(
            LeagueKey("generated-league".into()),
            fixtures::FixtureSnapshot {
                records: stale_records.to_vec(),
                coverage: fixtures::FixtureCoverage::Stale,
                covered_interval: None,
                observed_at: Some(11_000),
            },
        )]),
        12_000,
    );
    let retained_paths = stale
        .team_logos(&TeamKey("local-a".into()), true)
        .map(|logo| {
            assert!(!logo.has_current_metadata());
            logo.cache_identity().1.href.rsplit('/').next().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(retained_paths, paths(true));

    let mut current = artwork_fixture(
        "generated-current",
        Vec::new(),
        vec![
            logo("local-a", "score-dark.png", None),
            logo("local-a", "score-neutral.png", None),
        ],
    );
    let current_league = LeagueKey("generated-current-league".into());
    current.event.league = current_league.clone();
    current.identity.league = current_league.0.clone();
    let mut mixed = SportsSnapshot::default();
    project(
        &mut mixed,
        fixtures::Observations::collect([
            (
                LeagueKey("generated-league".into()),
                fixtures::FixtureSnapshot {
                    records: stale_records.into(),
                    coverage: fixtures::FixtureCoverage::Stale,
                    covered_interval: None,
                    observed_at: Some(11_000),
                },
            ),
            (
                current_league,
                fixtures::FixtureSnapshot {
                    records: vec![current],
                    coverage: fixtures::FixtureCoverage::Complete,
                    covered_interval: None,
                    observed_at: Some(12_000),
                },
            ),
        ]),
        12_000,
    );
    let observations = |file: &str, dark| {
        mixed
            .team_logos(&TeamKey("local-a".into()), dark)
            .filter(|logo| logo.cache_identity().1.href.ends_with(file))
            .map(fixtures::TeamLogo::has_current_metadata)
            .collect::<Vec<_>>()
    };
    assert_eq!(observations("/score-dark.png", true), [false, true]);
    assert_eq!(observations("/score-dark.png", false), [true]);
    assert_eq!(observations("/score-neutral.png", true), [true]);
}

#[test]
fn reobserving_a_retained_logo_at_capacity_preserves_other_fallbacks() {
    use fixtures::TeamLogoObservation::{Current, Retained};

    let candidates = (0..12)
        .map(|index| logo("local-a", &format!("generated-{index}.png"), None))
        .collect();
    let retained = artwork_fixture("generated-retained", candidates, Vec::new());
    let current = artwork_fixture(
        "generated-current",
        vec![retained.logos[0].clone()],
        Vec::new(),
    );
    let mut snapshot = SportsSnapshot::default();
    publish_team_logos(&mut snapshot.team_logos, &retained, None, Retained);
    publish_team_logos(&mut snapshot.team_logos, &current, None, Current);

    let selected = snapshot
        .team_logos(&TeamKey("local-a".into()), true)
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 12);
    assert_eq!(
        selected
            .iter()
            .filter(|logo| logo.has_current_metadata())
            .map(|logo| logo.cache_identity().1.href.rsplit('/').next().unwrap())
            .collect::<Vec<_>>(),
        ["generated-0.png"]
    );
}

#[test]
fn reviewed_home_first_matchups_reorder_roles_scores_and_logos_together() {
    let league = LeagueKey("premier-league".into());
    let mut listed = game("generated-listing", ["calderby", "thornwick"]);
    listed.league = league.clone();
    let channel = option("generated-channel", listed.clone());
    let identity = FixtureRef {
        provider: "generated-scoreboard".into(),
        sport: "soccer".into(),
        league: league.0.clone(),
        event: "generated-result".into(),
    };
    let approval = FixtureLinkApproval::new(
        identity.clone(),
        &channel,
        [
            TeamKey("generated-away".into()),
            TeamKey("generated-home".into()),
        ],
        "generated-review".into(),
    )
    .unwrap();
    let mut result = game("generated-result", ["generated-home", "generated-away"]);
    result.league = league.clone();
    result.scores = Some([3, 0]);
    let fixture = fixtures::FixtureRecord {
        identity,
        event: result,
        roles: vec![VenueRole::Home, VenueRole::Away],
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: vec![logo("generated-home", "home.png", None)],
        directory_logos: Vec::new(),
        completed_at: None,
    };
    let mut snapshot = SportsSnapshot {
        events: vec![listed.clone()],
        options: vec![channel],
        fixture_approvals: vec![approval.row],
        ..SportsSnapshot::default()
    };
    project(
        &mut snapshot,
        fixtures::Observations::collect([(
            league,
            fixtures::FixtureSnapshot {
                records: vec![fixture],
                coverage: fixtures::FixtureCoverage::Complete,
                covered_interval: listed.interval,
                observed_at: Some(11_000),
            },
        )]),
        11_000,
    );
    let [event] = snapshot.events.as_slice() else {
        panic!("expected one reviewed event");
    };
    let [home, away] = event
        .matchup(snapshot.venue_roles(&event.key))
        .pair()
        .unwrap();
    assert_eq!(event.key, listed.key);
    assert_eq!(
        (home.team.name.as_str(), home.role, home.score),
        ("thornwick", VenueRole::Home, Some(3))
    );
    assert_eq!(
        (away.team.name.as_str(), away.role, away.score),
        ("calderby", VenueRole::Away, Some(0))
    );
    assert_eq!(snapshot.team_logos(&home.team.key, true).count(), 1);
    assert_eq!(snapshot.team_logos(&away.team.key, true).count(), 0);
}

#[test]
fn reviewed_matchups_keep_roles_scores_and_logos_in_the_display_pair() {
    check_reviewed_order("premier-league", "soccer", ["calderby", "thornwick"], 0);
    check_reviewed_order("nba", "basketball", ["thornwick", "calderby"], 1);
}

fn check_reviewed_order(league: &str, sport: &str, names: [&str; 2], home_index: usize) {
    let league = LeagueKey(league.into());
    let mut listed = game("generated-listing", names);
    listed.league = league.clone();
    let channel = option("generated-channel", listed.clone());
    let identity = FixtureRef {
        provider: "generated-scoreboard".into(),
        sport: sport.into(),
        league: league.0.clone(),
        event: "generated-result".into(),
    };
    let mapped = names.map(|name| {
        TeamKey(
            if name == "thornwick" {
                "generated-home"
            } else {
                "generated-away"
            }
            .into(),
        )
    });
    let approval = FixtureLinkApproval::new(
        identity.clone(),
        &channel,
        mapped,
        "generated-review".into(),
    )
    .unwrap();
    let mut result = game("generated-result", ["generated-home", "generated-away"]);
    result.league = league.clone();
    result.scores = Some([3, 0]);
    let fixture = fixtures::FixtureRecord {
        identity,
        event: result,
        roles: vec![VenueRole::Home, VenueRole::Away],
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: vec![logo("generated-home", "home.png", None)],
        directory_logos: Vec::new(),
        completed_at: None,
    };
    let mut snapshot = SportsSnapshot {
        events: vec![listed.clone()],
        options: vec![channel],
        fixture_approvals: vec![approval.row],
        ..SportsSnapshot::default()
    };
    project(
        &mut snapshot,
        fixtures::Observations::collect([(
            league,
            fixtures::FixtureSnapshot {
                records: vec![fixture],
                coverage: fixtures::FixtureCoverage::Complete,
                covered_interval: listed.interval,
                observed_at: Some(11_000),
            },
        )]),
        11_000,
    );
    let [event] = snapshot.events.as_slice() else {
        panic!("expected one reviewed event");
    };
    let pair = event
        .matchup(snapshot.venue_roles(&event.key))
        .display_pair()
        .unwrap();
    let (home, away) = (pair[home_index], pair[1 - home_index]);
    assert_eq!(event.key, listed.key);
    assert_eq!(
        (home.team.name.as_str(), home.role, home.score),
        ("thornwick", VenueRole::Home, Some(3))
    );
    assert_eq!(
        (away.team.name.as_str(), away.role, away.score),
        ("calderby", VenueRole::Away, Some(0))
    );
    assert_eq!(snapshot.team_logos(&home.team.key, true).count(), 1);
    assert_eq!(snapshot.team_logos(&away.team.key, true).count(), 0);
}

#[test]
fn a_display_order_change_does_not_invalidate_a_fixture_airing() {
    use crate::sports::{
        FixtureProof, fixture_current,
        retrieval::{NameEvidence, Retrieval},
    };

    let league = LeagueKey("premier-league".into());
    let mut event = game("generated-fixture", ["calderby rovers", "thornwick united"]);
    event.league = league;
    let kickoff = event.interval.unwrap();
    let mut channel = option("generated-channel", event.clone());
    let proof = channel.proof.as_mut().unwrap();
    proof.title = "Premier League: Thornwick United v Calderby Rovers".into();
    let reference = FixtureRef {
        provider: "generated-scoreboard".into(),
        sport: "soccer".into(),
        league: event.league.0.clone(),
        event: "generated-result".into(),
    };
    proof.fixture = Some(FixtureProof {
        identity: reference.clone(),
        event: event.key.clone(),
        kickoff,
        teams: [
            event.participants[1].key.clone(),
            event.participants[0].key.clone(),
        ],
        names: NameEvidence::Title,
        direct: true,
        candidate: None,
        guide_event: None,
    });
    let refreshed = fixtures::FixtureRecord {
        identity: reference,
        event,
        roles: vec![VenueRole::Unspecified; 2],
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    };
    assert!(fixture_current(proof, &Retrieval::new([&refreshed])));
}

#[test]
fn a_called_off_fixture_never_supplies_scores_to_a_local_listing() {
    // Characterizes the called-off status test in `verified_mapping` before
    // the status sets move to iptv-core (logic plan wave 2).
    for (status, mapped) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Live, true),
        (EventStatus::Final, true),
        (EventStatus::Unknown, true),
        (EventStatus::Postponed, false),
        (EventStatus::Canceled, false),
    ] {
        let shown = game("generated-local", ["local-a", "local-b"]);
        let primary = option("generated-primary", shown.clone());
        let identity = FixtureRef {
            provider: "generated-provider".into(),
            sport: "generated-sport".into(),
            league: "generated-league".into(),
            event: "generated-upstream".into(),
        };
        let mut imported = game("generated-fixture", ["fixture-a", "fixture-b"]);
        imported.scores = Some([23, 17]);
        imported.status = status;
        let fixture = fixtures::FixtureRecord {
            identity: identity.clone(),
            event: imported,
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
        };
        let approval = FixtureLinkApproval::new(
            identity,
            &primary,
            ["fixture-a", "fixture-b"].map(|key| TeamKey(key.into())),
            "generated-review".into(),
        )
        .unwrap()
        .row;
        let mut snapshot = SportsSnapshot {
            events: vec![shown.clone()],
            options: vec![primary],
            fixture_approvals: vec![approval],
            ..SportsSnapshot::default()
        };
        project(
            &mut snapshot,
            fixtures::Observations::collect([(
                LeagueKey("generated-league".into()),
                fixtures::FixtureSnapshot {
                    records: vec![fixture],
                    coverage: fixtures::FixtureCoverage::Complete,
                    covered_interval: None,
                    observed_at: Some(11_000),
                },
            )]),
            11_000,
        );
        let local = snapshot
            .events
            .iter()
            .find(|event| event.key == shown.key)
            .expect("the local game stays published");
        assert_eq!(
            local.scores.is_some(),
            mapped,
            "{status:?}: scores reach the local game only from a game that is not called off"
        );
    }
}
