use super::*;
use crate::inspection::ChannelRef;
use iptv_core::sports::{Event, LeagueKey, Team};
use iptv_library::SourceId;
use iptv_providers::ContentId;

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
    let hints = collect(games(&single, now), &rows, &[]);
    let channels: Vec<_> = hints[0]
        .options
        .iter()
        .map(|hint| hint.choice.option.channel.channel.as_str())
        .collect();
    assert_eq!(channels, ["named-slot", "affiliate"]);

    let second = fixture("generated-rematch", 1_600 + 3 * 86_400);
    let ambiguous = observed(vec![first, second]);
    let rechecked = current(hints, &ambiguous, now);
    assert_eq!(rechecked.len(), 1);
    assert_eq!(rechecked[0].option.channel.channel, "affiliate");

    let hints = collect(games(&ambiguous, now), &rows, &[]);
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
    let hints = collect(games(&before, now), &rows, &[]);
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
    let hints = collect(games(&schedule, now), &rows, &[]);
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
    let hints = collect(games(&schedule, now), &rows, &[]);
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
