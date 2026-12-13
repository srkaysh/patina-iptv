use super::*;
use crate::inspection::ChannelRef;
use iptv_core::sports::{Event, LeagueKey, Team};
use iptv_library::SourceId;
use iptv_providers::ContentId;

fn guide_window() -> Interval {
    Interval::new(1_000, 4 * 86_400).unwrap()
}

fn fixture(id: &str, start: i64) -> fixtures::FixtureRecord {
    let league = LeagueKey("premier-league".into());
    fixtures::FixtureRecord {
        identity: FixtureRef {
            provider: "espn".into(),
            sport: "soccer".into(),
            league: league.0.clone(),
            event: id.into(),
        },
        event: Event {
            key: EventKey(id.into()),
            league,
            participants: ["Generated City", "Generated Rovers"]
                .into_iter()
                .map(|name| Team {
                    key: TeamKey(name.into()),
                    name: name.into(),
                    initials: String::new(),
                    short_name: None,
                })
                .collect(),
            interval: Interval::new(start, start + 7_200),
            status: EventStatus::Scheduled,
            scores: None,
        },
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: Vec::new(),
        season: None,
        edition: None,
        broadcasts: vec![BroadcastOffer {
            network: "Generated Over-Air Network".into(),
            affiliate: Some("KQZX-TV".into()),
            language: Some("en".into()),
            region: Some("Home".into()),
        }],
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    }
}

fn observed(records: Vec<fixtures::FixtureRecord>) -> fixtures::Observations {
    fixtures::Observations::collect([(
        LeagueKey("premier-league".into()),
        fixtures::FixtureSnapshot {
            records,
            coverage: fixtures::FixtureCoverage::Partial,
            covered_interval: None,
            observed_at: Some(1_000),
        },
    )])
}

fn channel(id: &str, name: &str) -> SportsChannel {
    SportsChannel {
        key: ChannelRef {
            source: SourceId(1),
            content: ContentId::from_stored(id),
        },
        source_incarnation: "generated-incarnation".into(),
        source_name: "Generated lineup".into(),
        name: name.into(),
        station_name: Some(name.into()),
        group_name: None,
        occupied: Vec::new(),
        epg_id: None,
        epg_name: None,
        unlisted: true,
    }
}

#[test]
fn an_affiliate_and_a_named_slot_can_suggest_feeds_but_a_rematch_makes_the_slot_ambiguous() {
    let first = fixture("generated-game", 1_600);
    let rows = [
        channel("affiliate", "US | KQZX-DT HD"),
        channel("other-affiliate", "US | KQZY-HD"),
        channel(
            "named-slot",
            "Premier League 8: Generated Rovers vs Generated City",
        ),
        channel("unnamed-slot", "KQZX-TV Event 9"),
        channel("paused-slot", "KQZX-TV NHL 1"),
        channel(
            "replay",
            "Replay | Premier League: Generated Rovers vs Generated City",
        ),
    ];
    let now = 1_000;
    let single = observed(vec![first.clone()]);
    let hints = collect(games(&single, now), guide_window(), &rows, &[]);
    let channels: Vec<_> = hints[0]
        .options
        .iter()
        .map(|hint| hint.choice.option.channel.channel.as_str())
        .collect();
    assert_eq!(channels, ["named-slot", "affiliate"]);
    let exclusions = rows
        .iter()
        .take(3)
        .map(|r| {
            (
                r.key.clone(),
                vec![Binding {
                    subject: iptv_core::sports::mappings::Subject {
                        source: 1,
                        incarnation: r.source_incarnation.clone(),
                        item: Item::Channel(r.key.content.to_string()),
                    },
                    target: Target::League(first.event.league.clone()),
                    priority: Priority::Ignore,
                }],
            )
        })
        .collect();
    let ignored = collect_with_feeds(
        games(&single, now),
        guide_window(),
        &rows,
        &[],
        &BTreeMap::new(),
        &exclusions,
        &mut Vec::new(),
    );
    assert!(current(ignored, &single, now).is_empty());

    let second = fixture("generated-rematch", 1_600 + 3 * 86_400);
    let ambiguous = observed(vec![first, second]);
    let rechecked = current(hints, &ambiguous, now);
    assert_eq!(rechecked.len(), 1);
    assert_eq!(rechecked[0].option.channel.channel, "affiliate");

    let hints = collect(games(&ambiguous, now), guide_window(), &rows, &[]);
    assert_eq!(hints.len(), 2);
    for set in hints {
        assert_eq!(set.options.len(), 1);
        assert_eq!(set.options[0].choice.option.channel.channel, "affiliate");
    }
}

#[test]
fn suggestions_from_an_old_broadcast_publication_are_dropped() {
    let first = fixture("generated-game", 1_600);
    let mut changed = first.clone();
    changed.broadcasts[0].affiliate = Some("KQZY-TV".into());
    let rows = [channel("affiliate", "KQZX-DT")];
    let now = 1_000;
    let before = observed(vec![first]);
    let after = observed(vec![changed]);
    let hints = collect(games(&before, now), guide_window(), &rows, &[]);
    assert_eq!(hints.len(), 1);
    assert!(current(hints, &after, now).is_empty());
}

fn team_fixture(id: &str, start: i64) -> fixtures::FixtureRecord {
    let mut record = fixture(id, start);
    record.broadcasts.clear();
    record.event.participants = ["Quillhaven United", "Mossgate City"]
        .into_iter()
        .map(|name| directory::team_from_name("premier-league", name).unwrap())
        .collect();
    record
}

fn grouped(id: &str, group: &str, name: &str) -> SportsChannel {
    SportsChannel {
        group_name: Some(group.into()),
        ..channel(id, name)
    }
}

#[test]
fn team_feeds_follow_both_participants_across_games_without_airing_proof() {
    let now = 1_000;
    let first = team_fixture("one", 1_600);
    let second = team_fixture("two", 88_000);
    let schedule = observed(vec![first.clone(), second]);
    let mut away = grouped("away", "EPL", "Mossgate");
    away.unlisted = false;
    away.occupied.push(iptv_library::inspection::TimeWindow {
        from: 1_601,
        to: 88_000,
    });
    let rows = [
        grouped("home", "UK | Premier League", "EPL: Quillhaven Utd HD"),
        away,
        grouped("wrong", "NFL", "Mossgate"),
        grouped("mixed", "Premier League", "NBA: Mossgate"),
        grouped("show", "EPL", "Mossgate Highlights"),
        grouped("other", "EPL", "Thornwick City"),
        grouped("replay", "EPL", "Replay | Mossgate"),
        channel("no-group", "Mossgate"),
    ];
    let hints = collect(games(&schedule, now), guide_window(), &rows, &[]);
    let choices = current(hints, &schedule, now);
    let mut found = Vec::new();
    for choice in &choices {
        assert_eq!(choice.option.status, WatchStatus::Possible);
        assert!(choice.proof().is_err());
        found.push((
            choice.option.event.0.as_str(),
            choice.option.channel.channel.as_str(),
        ));
    }
    assert_eq!(found, [("one", "home"), ("two", "home"), ("two", "away")]);
    let hints = collect(games(&schedule, now), guide_window(), &rows, &[]);
    let mut canceled = first;
    canceled.event.status = EventStatus::Canceled;
    assert!(current(hints, &observed(vec![canceled]), now).is_empty());
}

#[test]
fn a_team_needs_a_unique_original_station_in_the_group_roster() {
    let mut row = grouped("station", "USA | NFL", "US: NFL Northport HD");
    row.name = "High Plains".into();
    assert_eq!(
        dedicated_team(&row),
        Some(directory::team_from_name("nfl", "Northport").unwrap().key)
    );
    row.group_name = Some("USA | NFL Team Channels".into());
    assert_eq!(
        dedicated_team(&row),
        Some(directory::team_from_name("nfl", "Northport").unwrap().key)
    );
    row.station_name = None;
    assert_eq!(dedicated_team(&row), None);
    assert_eq!(
        dedicated_team(&grouped("shared", "NBA", "Briar Harbor")),
        None
    );
    assert_eq!(
        dedicated_team(&grouped("extra", "NFL Replays", "Northport")),
        None
    );
}

#[test]
fn only_team_inference_requires_a_full_unoccupied_guide_window() {
    let now = 1_000;
    let mut record = team_fixture("one", 1_600);
    record.broadcasts = fixture("one", 1_600).broadcasts;
    let schedule = observed(vec![record]);
    let mut affiliate = grouped("affiliate", "EPL", "Mossgate");
    affiliate.epg_name = Some("KQZX-DT".into());
    affiliate.unlisted = false;
    affiliate
        .occupied
        .push(iptv_library::inspection::TimeWindow {
            from: 2_100,
            to: 2_900,
        });
    let rows = [affiliate, grouped("home", "EPL", "Quillhaven United")];
    for (start, end, expected) in [(1_600, 8_800, 2), (1_601, 8_800, 1), (1_600, 8_799, 1)] {
        let window = Interval::new(start, end).unwrap();
        let hints = collect(games(&schedule, now), window, &rows, &[]);
        let choices = current(hints, &schedule, now);
        assert_eq!(choices.len(), expected);
        assert!(
            choices
                .iter()
                .any(|choice| choice.option.channel.channel == "affiliate")
        );
    }
}

#[test]
fn scan_orders_league_and_announced_affiliate_before_generic_channels() {
    let record = fixture("generated-game", 1_600);
    let key = record.event.key.clone();
    let schedule = observed(vec![record]);
    let mut priority = scan_priority(&games(&schedule, 1_000));
    let league = priority(Some("UK | Premier League"), Some("Mossgate"), None);
    let affiliate = priority(None, Some("US | KQZX-TV HD"), None);
    let sports = priority(Some("Generated Sports"), None, None);
    let other = priority(Some("Generated Movies"), None, None);
    assert!(league < sports && affiliate < sports && sports < other);
    let mut snapshot = SportsSnapshot::default();
    super::super::project(&mut snapshot, schedule, 1_000);
    assert_eq!(
        snapshot.broadcast_networks(&key),
        ["Generated Over-Air Network"]
    );
    assert!(snapshot.options.is_empty());
}

#[test]
fn league_qualified_guide_ids_require_unique_uncontested_full_names() {
    let mut row = channel("generated", "Local Arena HD");
    row.epg_id = Some("BriarHarborGlimmers.NBA".into());
    let team = directory::team_from_name("nba", "Briar Harbor Glimmers")
        .unwrap()
        .key;
    assert_eq!(dedicated_team(&row), Some(team.clone()));
    row.group_name = Some("NFL".into());
    assert_eq!(dedicated_team(&row), None);
    row.group_name = Some("NBA".into());
    row.station_name = Some("NBA Northport".into());
    assert_eq!(dedicated_team(&row), None);
    row.station_name = Some("Local Arena".into());
    for label in [
        "BriarHarbor.nba",
        "Glimmers.nba",
        "BriarHarborGlimmers.other",
    ] {
        row.epg_id = Some(label.into());
        assert_eq!(dedicated_team(&row), None);
    }
}

#[test]
fn a_saved_feed_needs_its_original_incarnation_and_an_open_guide_slot() {
    let fixture = team_fixture("one", 1600);
    let team = fixture.event.participants[0].key.clone();
    let observed = observed(vec![fixture]);
    let mut row = channel("feed", "Generated Network");
    let preferred = [(
        team,
        Identity {
            source: 1,
            incarnation: row.source_incarnation.clone(),
            channel: "feed".into(),
        },
    )]
    .into();
    let suggestions = |row: &SportsChannel| {
        let hints = collect_with_feeds(
            games(&observed, 1000),
            guide_window(),
            std::slice::from_ref(row),
            &[],
            &preferred,
            &BTreeMap::new(),
            &mut Vec::new(),
        );
        current(hints, &observed, 1000)
    };
    let choices = suggestions(&row);
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].option.status, WatchStatus::Possible);
    row.occupied.push(iptv_library::inspection::TimeWindow {
        from: 1600,
        to: 2200,
    });
    assert!(suggestions(&row).is_empty());
    row.occupied.clear();
    row.source_incarnation = "replacement".into();
    assert!(suggestions(&row).is_empty());
}

#[test]
fn a_saved_edition_survives_quality_deduplication() {
    let fixture = team_fixture("one", 1600);
    let team = fixture.event.participants[1].key.clone();
    let schedule = observed(vec![fixture]);
    let rows = [
        grouped("sd", "EPL", "Mossgate SD"),
        grouped("hd", "EPL", "Mossgate 4K"),
    ];
    let preferred = [(
        team,
        Identity {
            source: 1,
            incarnation: rows[0].source_incarnation.clone(),
            channel: "sd".into(),
        },
    )]
    .into();
    let group = Binding {
        subject: iptv_core::sports::mappings::Subject {
            source: 1,
            incarnation: rows[0].source_incarnation.clone(),
            item: Item::Group("generated".into()),
        },
        target: Target::League(LeagueKey("premier-league".into())),
        priority: Priority::Preferred,
    };
    let rules = rows
        .iter()
        .map(|r| (r.key.clone(), vec![group.clone()]))
        .collect();
    let ignored = rows
        .iter()
        .map(|r| {
            (
                r.key.clone(),
                vec![Binding {
                    priority: Priority::Ignore,
                    ..group.clone()
                }],
            )
        })
        .collect();
    for assignments in [&BTreeMap::new(), &rules, &ignored] {
        let hints = collect_with_feeds(
            games(&schedule, 1000),
            guide_window(),
            &rows,
            &[],
            &preferred,
            assignments,
            &mut Vec::new(),
        );
        let choices = current(hints, &schedule, 1000);
        assert_eq!(choices[0].option.channel.channel, "sd");
    }
}

#[test]
fn a_second_edition_outside_the_read_window_prevents_automatic_mapping() {
    let fixture = team_fixture("one", 1600);
    let team = fixture.event.participants[1].key.clone();
    let schedule = observed(vec![fixture]);
    let rows = [grouped("sd", "EPL", "Mossgate SD")];
    let mut snapshot = SportsSnapshot::default();
    collect_with_feeds(
        games(&schedule, 1000),
        guide_window(),
        &rows,
        &[],
        &BTreeMap::new(),
        &BTreeMap::new(),
        &mut snapshot.team_feeds,
    );
    assert!(snapshot.detected_team_channels().contains_key(&team));
    snapshot.ambiguous_feeds.insert(team);
    assert!(snapshot.detected_team_channels().is_empty());
}

#[test]
fn a_replay_using_the_same_guide_id_is_not_a_second_edition() {
    let mut live = channel("live", "Local Arena HD");
    live.epg_id = Some("BriarHarborGlimmers.NBA".into());
    let mut replay = channel("delayed", "Local Arena Replay");
    replay.epg_id.clone_from(&live.epg_id);
    let team = dedicated_team(&live).unwrap();
    let mut snapshot = SportsSnapshot::default();
    collect_with_feeds(
        vec![],
        guide_window(),
        &[live, replay],
        &[],
        &BTreeMap::new(),
        &BTreeMap::new(),
        &mut snapshot.team_feeds,
    );
    assert_eq!(snapshot.detected_team_channels()[&team].channel, "live");
}

#[test]
fn manual_group_and_station_hints_stay_scoped_and_never_verify_a_game() {
    use crate::sports::mappings::Index;
    use iptv_core::sports::mappings::Subject;
    let fixture = team_fixture("one", 1600);
    let team = fixture.event.participants[1].key.clone();
    let schedule = observed(vec![fixture]);
    let rows = [
        channel("one", "Local One"),
        channel("two", "Local Two"),
        channel("other", "Unrelated"),
    ];
    let rule = |item, target, priority| Binding {
        subject: Subject {
            source: 1,
            incarnation: rows[0].source_incarnation.clone(),
            item,
        },
        target,
        priority,
    };
    let rules = [
        rule(
            Item::Group("generated".into()),
            Target::Team(team),
            Priority::Fallback,
        ),
        rule(
            Item::Channel("two".into()),
            Target::League(LeagueKey("premier-league".into())),
            Priority::Preferred,
        ),
        rule(
            Item::Channel("other".into()),
            Target::Sport("basketball".into()),
            Priority::Preferred,
        ),
    ];
    let active = active_targets(&games(&schedule, 1000));
    assert_eq!(
        crate::sports::mappings::scan_rank(&rules[2..], &active),
        None
    );
    assert_eq!(crate::sports::mappings::scan_rank(&rules, &active), Some(1));
    let index = Index::new(&rules);
    assert!(
        index
            .resolve(&rows[1].key, "new-incarnation", &[])
            .is_empty()
    );
    let assignments = rows
        .iter()
        .map(|r| {
            let groups = if r.key.content.as_str() == "one" {
                vec!["secondary".into(), "generated".into()]
            } else {
                vec![]
            };
            (
                r.key.clone(),
                index.resolve(&r.key, &r.source_incarnation, &groups),
            )
        })
        .collect();
    let hints = collect_with_feeds(
        games(&schedule, 1000),
        guide_window(),
        &rows,
        &[],
        &BTreeMap::new(),
        &assignments,
        &mut Vec::new(),
    );
    let choices = current(hints, &schedule, 1000);
    assert_eq!(
        choices
            .iter()
            .map(|c| c.option.channel.channel.as_str())
            .collect::<Vec<_>>(),
        ["two", "one"]
    );
    assert!(
        choices
            .iter()
            .all(|c| c.option.status == WatchStatus::Possible)
    );
}

#[test]
fn league_mapping_supplies_roster_and_respects_station_exclusions() {
    use iptv_core::sports::mappings::Subject;
    let team = directory::team_from_name("nfl", "Northport").unwrap().key;
    let mut rule = Binding {
        subject: Subject {
            source: 1,
            incarnation: "generated".into(),
            item: Item::Group("local".into()),
        },
        target: Target::League(LeagueKey("nfl".into())),
        priority: Priority::Preferred,
    };
    for name in ["Local", "NFL"] {
        assert_eq!(
            mapped_team_hint(
                Some(name),
                Some("Northport"),
                None,
                std::slice::from_ref(&rule)
            ),
            Some(team.clone())
        );
    }
    let group = rule.clone();
    rule.subject.item = Item::Channel("one".into());
    rule.target = Target::Team(team);
    rule.priority = Priority::Ignore;
    assert_eq!(
        mapped_team_hint(Some("Local"), Some("Northport"), None, &[group, rule]),
        None
    );
}
