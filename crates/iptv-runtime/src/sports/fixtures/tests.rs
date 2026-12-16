//! Generated provider data and owner lifecycle tests.
use super::*;
use crate::{Ports, Runtime, model::DatabaseKey};
use iptv_core::sports::EventStatus;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

const NOW: i64 = 1_794_009_600;
const ONE_DAY: i64 = 86_400;

fn window() -> FixtureWindow {
    FixtureWindow::new(
        LeagueKey("nba".into()),
        Interval::new(NOW, NOW + ONE_DAY).unwrap(),
    )
    .unwrap()
}

fn iso(time: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(time, 0)
        .unwrap()
        .to_rfc3339()
}

fn fixture(id: &str, kickoff: i64, score: Option<u16>) -> Value {
    json!({
        "id": id, "season": {"year": 2026},
        "date": iso(kickoff),
        "competitions": [{
            "id": id,
            "status": {"type": {"state": "in"}},
            "competitors": [
                {"homeAway": "home", "score": 3,
                    "team": {"id": "b", "displayName": "Generated Lake City",
                        "logo": "https://art.synthetic.invalid/b.png"}},
                {"homeAway": "away", "score": score,
                    "team": {"id": "a", "displayName": "Generated Northport",
                        "logo": "http://private.invalid/invalid.png"}}
            ],
            "broadcasts": [{"names": ["Generated Arena"]}]
        }]
    })
}

fn json_board(events: Vec<Value>, certify: bool) -> Vec<u8> {
    let count = events.len();
    let mut value = json!({"events": events});
    if certify {
        value["coverage"] = json!({
            "complete": true, "totalEvents": count, "nextPage": null,
            "from": iso(NOW), "to": iso(NOW + ONE_DAY)
        });
    }
    serde_json::to_vec(&value).unwrap()
}

#[test]
fn scoreboard_requires_positive_complete_coverage_and_preserves_zero_scores() {
    let scope = window();
    let first = fixture("x", NOW + 1, Some(0));
    let second = fixture("y", NOW + 1, None);
    let batch = parse_scoreboard(&json_board(vec![first, second], true), &scope).unwrap();
    assert_eq!(batch.coverage, FixtureCoverage::Complete);
    assert_eq!(
        batch.records.len(),
        2,
        "same time and teams can represent two fixtures"
    );
    assert_eq!(batch.records[0].event.scores, Some([0, 3]));
    assert_eq!(batch.records[0].roles, [Role::Away, Role::Home]);
    assert_eq!(
        batch.records[0].logos.len(),
        1,
        "reject non-HTTPS artwork metadata"
    );
    assert_eq!(batch.records[0].broadcasts[0].network, "Generated Arena");
    assert_ne!(batch.records[0].event.key, batch.records[1].event.key);
    assert_eq!(batch.records[1].event.scores, None);
    assert_eq!(
        parse_scoreboard(&json_board(vec![], false), &scope)
            .unwrap()
            .coverage,
        FixtureCoverage::Partial
    );
    assert_eq!(
        parse_scoreboard(&json_board(vec![], true), &scope)
            .unwrap()
            .coverage,
        FixtureCoverage::Complete
    );
    assert_eq!(
        parse_scoreboard(b"{bad", &scope),
        Err(FixtureError::InvalidResponse)
    );
}

#[test]
fn abandoned_scoreboard_fixture_keeps_no_partial_score() {
    let mut abandoned = fixture("abandoned", NOW + 1, Some(1));
    abandoned["competitions"][0]["status"]["type"] = json!({
        "name": "STATUS_ABANDONED",
        "state": "post",
        "completed": true,
    });

    let batch = parse_scoreboard(&json_board(vec![abandoned], true), &window()).unwrap();
    let event = &batch.records[0].event;
    assert_eq!((event.status, event.scores), (EventStatus::Canceled, None));
}

#[test]
fn premier_league_team_directory_preserves_saved_follows_and_provider_ids() {
    let league = iptv_core::sports::leagues::league("premier-league").unwrap();
    let data = json!({"sports": [{"leagues": [{"teams": [{"team": {
        "id": "990003",
        "displayName": "Quillhaven United",
        "shortDisplayName": "Quillhaven Utd",
        "abbreviation": "QHU"
    }}]}]}]});
    let teams = scoreboard::parse_teams_for(data.to_string().as_bytes(), "espn", league).unwrap();
    let [team] = teams.as_slice() else {
        panic!("expected one synthetic team");
    };
    // If a club's name is reused, its ESPN ID still controls the saved follow.
    assert_eq!(team.team.key.0, "fixture:espn:soccer:premier-league:990003");

    let scope = FixtureWindow::new(LeagueKey(league.key.into()), window().interval()).unwrap();
    let fixture = |away_id| {
        let mut game = fixture("generated-match", NOW + 1, Some(1));
        game["competitions"][0]["competitors"] = json!([
            {"homeAway": "home", "team": {"id": "990002", "displayName": "Mossgate City"}},
            {"homeAway": "away", "team": {"id": away_id, "displayName": "Quillhaven United"}}
        ]);
        scoreboard::parse_scoreboard_for(&json_board(vec![game], false), &scope, "espn", false)
            .unwrap()
            .records
            .remove(0)
    };
    let same_pair = super::super::fixture_links::automatic::same_pair;
    let expected = fixture("990001");
    let mut guide = expected.event.clone();
    guide.participants = super::super::listed_teams(&guide.league, league.schedule.empty_rows)
        .into_iter()
        .filter(|team| matches!(team.name.as_str(), "Quillhaven United" | "Mossgate City"))
        .collect();
    let follows =
        super::super::SportsFollows::from(vec![iptv_library::inspection::SportsPreference::Team(
            "fixture:espn:soccer:premier-league:990001".into(),
        )]);
    for event in [&expected.event, &guide] {
        assert!(
            event
                .participants
                .iter()
                .any(|team| follows.teams.contains(&team.key))
        );
    }
    assert!(same_pair(&guide, &expected));
    assert!(!same_pair(&guide, &fixture("990003")));
}

#[test]
fn college_football_keeps_saved_espn_team_ids_when_names_match() {
    let league = iptv_core::sports::leagues::league("ncaaf").unwrap();
    let renamed_team = json!({
        "id": "990009",
        "displayName": "Briarport (Coast) Glimmers",
        "shortDisplayName": "Briarport Coast",
    });
    let data = json!({"sports": [{"leagues": [{"teams": [{"team": renamed_team}]}]}]});
    let teams = scoreboard::parse_teams_for(data.to_string().as_bytes(), "espn", league).unwrap();
    assert_eq!(
        teams[0].team.key.0,
        "fixture:espn:football:college-football:990009"
    );

    let scope = FixtureWindow::new(LeagueKey(league.key.into()), window().interval()).unwrap();
    let game = |away_id| {
        let mut game = fixture("generated-college-game", NOW + 1, Some(1));
        game["competitions"][0]["competitors"] = json!([
            {"homeAway": "home", "team": {"id": "990003", "displayName": "Quillgate State Rimebirds"}},
            {"homeAway": "away", "team": {"id": away_id, "displayName": "Briarport (Coast) Glimmers"}}
        ]);
        scoreboard::parse_scoreboard_for(&json_board(vec![game], false), &scope, "espn", false)
            .unwrap()
            .records
            .remove(0)
    };
    let expected = game("990001");
    let mut guide = expected.event.clone();
    guide.participants = ["Briarport Coast", "Quillgate State"]
        .map(|name| super::super::directory::team_from_name("ncaaf", name).unwrap())
        .into();
    let same_pair = super::super::fixture_links::automatic::same_pair;
    assert!(same_pair(&guide, &expected));
    assert!(!same_pair(&guide, &game("990009")));
}

#[test]
fn generated_home_first_finals_keep_scores_and_teams_aligned() {
    let scope =
        FixtureWindow::new(LeagueKey("premier-league".into()), window().interval()).unwrap();
    let mut result = fixture("generated-result", NOW + 1, Some(1));
    let competition = &mut result["competitions"][0];
    competition["status"]["type"] = json!({"state": "post", "completed": true});
    competition["competitors"][0]["team"]["shortDisplayName"] = json!("Lake City");
    competition["competitors"][1]["team"]["shortDisplayName"] = json!("Northport");
    competition["competitors"].as_array_mut().unwrap().reverse();
    let batch = parse_scoreboard(&json_board(vec![result], false), &scope).unwrap();
    let record = &batch.records[0];
    assert_eq!(record.event.status, EventStatus::Final);
    assert_eq!(record.roles, [Role::Home, Role::Away]);
    assert_eq!(record.event.participants[0].name, "Generated Lake City");
    assert_eq!(record.event.participants[1].name, "Generated Northport");
    assert_eq!(
        record.event.participants[0].short_name.as_deref(),
        Some("Lake City")
    );
    assert_eq!(
        record.event.participants[1].short_name.as_deref(),
        Some("Northport")
    );
    assert_eq!(record.event.scores, Some([3, 1]));
    assert!(
        record.matchup_names[0]
            .iter()
            .any(|name| name == "Generated Lake City")
    );
    assert_eq!(record.logos[0].team, record.event.participants[0].key);
}

#[test]
fn neutral_finals_use_identity_order_even_with_administrative_sides() {
    let scope =
        FixtureWindow::new(LeagueKey("premier-league".into()), window().interval()).unwrap();
    let mut result = fixture("generated-neutral", NOW + 1, Some(0));
    let competition = &mut result["competitions"][0];
    competition["status"]["type"] = json!({"state": "post", "completed": true});
    competition["neutralSite"] = json!(true);
    for competitor in competition["competitors"].as_array_mut().unwrap() {
        competitor["score"] = json!(0);
    }
    let batch = parse_scoreboard(&json_board(vec![result], false), &scope).unwrap();
    let record = &batch.records[0];
    assert_eq!(record.roles, [Role::Neutral; 2]);
    assert_eq!(record.matchup().venue_order(), None);
    assert!(record.event.participants[0].key < record.event.participants[1].key);
    assert_eq!(record.event.scores, Some([0, 0]));
}

#[test]
fn schedule_abbreviations_require_upstream_evidence() {
    use crate::sports::retrieval::{Match, NameEvidence, Retrieval};

    let kickoff = NOW + 1;
    let mut game = fixture("generated-initials", kickoff, None);
    let generated = parse_scoreboard(&json_board(vec![game.clone()], true), &window()).unwrap();
    let participants = &generated.records[0].event.participants;
    assert_eq!(participants[0].initials, "GN");
    assert_eq!(participants[1].initials, "GLC");
    let retrieval = Retrieval::new(&generated.records);
    assert!(matches!(
        retrieval.find("GN vs GLC", None, "", "Generated Arena", None, kickoff),
        Match::Unknown
    ));

    let competitors = &mut game["competitions"][0]["competitors"];
    competitors[0]["team"]["abbreviation"] = json!("GLC");
    competitors[1]["team"]["abbreviation"] = json!("GN");
    let supplied = parse_scoreboard(&json_board(vec![game], true), &window()).unwrap();
    let retrieval = Retrieval::new(&supplied.records);
    assert!(matches!(
        retrieval.find("GN vs GLC", None, "", "Generated Arena", None, kickoff),
        Match::Unique(_, NameEvidence::Title)
    ));
}

#[test]
fn moves_keep_identity_and_malformed_or_conflicting_rows_cannot_prove_absence() {
    let original = fixture("x", NOW + 1, Some(0));
    let mut moved = fixture("x", NOW + 3600, Some(0));
    moved["competitions"][0]["status"]["type"] = json!({"name": "STATUS_POSTPONED"});
    let old = parse_scoreboard(&json_board(vec![original.clone()], true), &window()).unwrap();
    let new = parse_scoreboard(&json_board(vec![moved.clone()], true), &window()).unwrap();
    assert_eq!(old.records[0].event.key, new.records[0].event.key);
    assert_eq!(new.records[0].event.status, EventStatus::Postponed);
    let conflicting =
        parse_scoreboard(&json_board(vec![original, moved], true), &window()).unwrap();
    assert_eq!(conflicting.coverage, FixtureCoverage::Partial);
    assert!(
        conflicting.records.is_empty(),
        "duplicate upstream ID disagrees"
    );
    let malformed = parse_scoreboard(&json_board(vec![json!({})], true), &window()).unwrap();
    assert!(malformed.records.is_empty());
    assert_eq!(malformed.coverage, FixtureCoverage::Partial);
}

#[test]
fn explicit_tbd_keeps_identity_and_offset_timestamps_obey_the_utc_window() {
    let mut game = fixture("x", NOW + 90, None);
    game["competitions"][0]["dateValid"] = json!(false);
    let tbd = parse_scoreboard(&json_board(vec![game.clone()], true), &window()).unwrap();
    assert!(tbd.records[0].event.interval.is_none());
    game["competitions"][0]["dateValid"] = json!(true);
    let offset = chrono::FixedOffset::west_opt(4 * 3600).unwrap();
    game["date"] = json!(
        chrono::DateTime::<chrono::Utc>::from_timestamp(NOW + 90, 0)
            .unwrap()
            .with_timezone(&offset)
            .to_rfc3339()
    );
    let timed = parse_scoreboard(&json_board(vec![game], true), &window()).unwrap();
    assert_eq!(timed.records[0].event.key, tbd.records[0].event.key);
    assert_eq!(timed.records[0].event.interval.unwrap().start(), NOW + 90);
}

#[test]
fn a_live_fixture_that_crosses_the_window_start_survives_discovery_and_cache() {
    let overlapping = fixture("in-progress", NOW - 1, Some(0));
    let ended = fixture("ended-at-boundary", NOW - 135 * 60, Some(0));
    let batch = parse_scoreboard(&json_board(vec![overlapping, ended], true), &window()).unwrap();
    assert_eq!(batch.coverage, FixtureCoverage::Complete);
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.records[0].event.interval.unwrap().start(), NOW - 1);

    let (_directory, owner, executor) = runtime();
    allow(
        &owner,
        SyntheticProvider::new(batch.records.clone(), batch.coverage),
    );
    let cached = executor
        .block_on(owner.refresh_sports_fixtures(window(), NOW))
        .unwrap();
    assert_eq!(cached.records, batch.records);
}

#[test]
fn non_team_observations_keep_titles_and_do_not_expand_other_leagues_coverage() {
    use crate::sports::{SportsSnapshot, fixture_links};

    let bounds = window().interval();
    let pga = FixtureWindow::new(LeagueKey("pga".into()), bounds).unwrap();
    let atp = FixtureWindow::new(LeagueKey("atp".into()), bounds).unwrap();
    let nfl = FixtureWindow::new(LeagueKey("nfl".into()), bounds).unwrap();
    let tournament = json!({
        "id": "generated-tournament",
        "name": "Generated Invitational",
        "date": iso(NOW + 600),
        "status": {"type": {"state": "pre"}}
    });
    let draw = json!({
        "id": "generated-draw",
        "date": iso(NOW + 300),
        "name": "Generated Tournament Draw",
        "competitions": [{
            "id": "generated-draw-match",
            "competitors": [
                {"athlete": {"displayName": "Generated Player A"}},
                {"athlete": {"displayName": "Generated Player B"}}
            ]
        }]
    });
    let tournament_data = parse_scoreboard(&json_board(vec![tournament], true), &pga).unwrap();
    let draw_data = parse_scoreboard(&json_board(vec![draw], false), &atp).unwrap();
    assert_eq!(tournament_data.coverage, FixtureCoverage::Complete);
    assert_eq!(draw_data.coverage, FixtureCoverage::Partial);
    for game in tournament_data.records.iter().chain(&draw_data.records) {
        assert!(game.event.participants.is_empty());
        assert!(game.event.scores.is_none());
    }

    let as_window = |scope: FixtureWindow, data: FixtureBatch| {
        (
            scope.league().clone(),
            FixtureSnapshot {
                records: data.records,
                coverage: data.coverage,
                covered_interval: (data.coverage == FixtureCoverage::Complete)
                    .then_some(scope.interval()),
                observed_at: Some(NOW),
            },
        )
    };
    let mut snapshot = SportsSnapshot::default();
    fixture_links::project(
        &mut snapshot,
        Observations::collect([
            as_window(pga.clone(), tournament_data),
            as_window(atp, draw_data),
            (nfl.league().clone(), FixtureSnapshot::default()),
        ]),
        NOW,
    );
    assert_eq!(snapshot.fixture_coverage, FixtureCoverage::Partial);
    assert_eq!(
        snapshot.complete_fixture_windows(),
        &BTreeMap::from([(pga.league().clone(), pga.interval())])
    );
    let tournament = snapshot.search("Invitational")[0];
    assert_eq!(
        snapshot.fixture_event_label(&tournament.key),
        Some("Generated Invitational")
    );
    let matchup = snapshot.search("Player B")[0];
    assert_eq!(
        snapshot.fixture_event_label(&matchup.key),
        Some("Generated Player A vs Generated Player B")
    );
    assert!(snapshot.reminder_event_keys().contains(&tournament.key));
    assert!(!snapshot.reminder_event_keys().contains(&matchup.key));
    assert!(snapshot.options.is_empty());
}

struct Script(Arc<Mutex<VecDeque<Result<FixtureBatch, FixtureError>>>>);
impl FixtureProvider for Script {
    fn leagues(&self) -> Vec<LeagueKey> {
        vec![window().league().clone()]
    }

    fn fixtures(
        &self,
        _: FixtureWindow,
        _: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(async { self.0.lock().unwrap().pop_front().unwrap() })
    }
}

fn runtime() -> (tempfile::TempDir, Runtime, tokio::runtime::Runtime) {
    let directory = tempfile::tempdir().unwrap();
    let owner = Runtime::new(Ports::new(directory.path().into(), |_| {
        Ok(DatabaseKey::from_bytes([0x36; 32]))
    }));
    owner.start_services();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    (directory, owner, executor)
}

fn allow(owner: &Runtime, provider: impl FixtureProvider + 'static) {
    owner.set_synthetic_sports_provider(Some(Arc::new(provider)));
    owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    owner.set_sports_fixtures_visible(true);
}

fn block_on_ui<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    assert!(tokio::runtime::Handle::try_current().is_err());
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
            return result;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!remaining.is_zero(), "fixture result did not wake the UI");
        std::thread::park_timeout(remaining);
    }
}

#[test]
fn fixtures_remain_visible_when_the_local_guide_times_out() {
    use crate::inspection::{InspectionControl, InspectionError};
    use crate::sports::{FollowState, GuideCoverage, SportsFollow};

    let (_directory, owner, executor) = runtime();
    let scope = window();
    let batch = parse_scoreboard(
        &json_board(vec![fixture("generated-game", NOW + 60, Some(0))], true),
        &scope,
    )
    .unwrap();
    let event = batch.records[0].event.key.clone();
    allow(
        &owner,
        SyntheticProvider::new(batch.records, batch.coverage),
    );
    executor
        .block_on(owner.refresh_sports_fixtures(scope.clone(), NOW))
        .unwrap();
    executor
        .block_on(owner.set_sports_follow(
            SportsFollow::League(scope.league().clone()),
            FollowState::Following,
        ))
        .unwrap();

    let read = |cancel| {
        executor.block_on(owner.query_sports(
            scope.interval(),
            NOW,
            InspectionControl {
                timeout: Duration::ZERO,
                cancel,
            },
        ))
    };
    let snapshot = read(CancelToken::new()).unwrap();
    assert!(snapshot.guide_read_failed());
    assert_eq!(snapshot.coverage, GuideCoverage::Unknown);
    assert_eq!(snapshot.fixture_coverage, FixtureCoverage::Complete);
    assert_eq!(snapshot.events.len(), 1);
    assert_eq!(snapshot.events[0].key, event);
    assert!(snapshot.options.is_empty());
    let follows = executor.block_on(owner.list_sports_follows()).unwrap();
    assert!(follows.leagues.contains(scope.league()));

    let canceled = CancelToken::new();
    canceled.cancel();
    assert_eq!(read(canceled).unwrap_err(), InspectionError::Canceled);
    owner.set_sports_fixture_consent(FixtureConsent::Disabled);
    assert_eq!(
        read(CancelToken::new()).unwrap_err(),
        InspectionError::Deadline
    );
}

#[test]
fn partial_and_failed_refresh_keep_last_good_fixtures_then_complete_absence_replaces() {
    let (_directory, owner, executor) = runtime();
    let generated = parse_scoreboard(
        &json_board(vec![fixture("x", NOW + 1, Some(0))], true),
        &window(),
    )
    .unwrap();
    let logo_team = generated.records[0].logos[0].team.clone();
    let logo_is_current = |now| {
        let mut snapshot = crate::sports::SportsSnapshot::default();
        let observed = crate::sports::observe_fixtures(
            &owner.sports_state().fixtures,
            window().interval(),
            now,
        );
        crate::sports::fixture_links::project(&mut snapshot, observed, now);
        snapshot.team_logos[&logo_team][0].has_current_metadata()
    };
    let partial = FixtureBatch {
        records: Vec::new(),
        coverage: FixtureCoverage::Partial,
    };
    let empty = FixtureBatch {
        records: Vec::new(),
        coverage: FixtureCoverage::Complete,
    };
    let responses = Arc::new(Mutex::new(VecDeque::from([
        Ok(generated),
        Ok(partial),
        Err(FixtureError::RateLimited(Duration::from_secs(120))),
        Ok(empty),
    ])));
    allow(&owner, Script(responses.clone()));
    let fetch = |now| executor.block_on(owner.refresh_sports_fixtures(window(), now));
    assert_eq!(fetch(NOW).unwrap().records.len(), 1);
    assert!(logo_is_current(NOW));
    assert_eq!(fetch(NOW + 1).unwrap().records.len(), 1, "use fresh cache");
    let partial = fetch(NOW + 60).unwrap();
    assert_eq!(
        partial.records.len(),
        1,
        "partial absence must retain last good event"
    );
    assert_eq!(partial.coverage, FixtureCoverage::Partial);
    assert!(!logo_is_current(NOW + 60));
    owner
        .sports_state()
        .fixtures
        .visit_fresh(&window(), NOW + 60, |_| {
            panic!("retained unobserved fixtures cannot corroborate current airings")
        });
    assert_eq!(
        fetch(NOW + 120),
        Err(FixtureError::RateLimited(Duration::from_secs(120)))
    );
    let stale = owner.cached_sports_fixtures(&window(), NOW + 120);
    assert_eq!(stale.coverage, FixtureCoverage::Stale);
    assert_eq!(stale.records[0].event.scores, None);
    assert_eq!(
        fetch(NOW + 239),
        Err(FixtureError::RateLimited(Duration::from_secs(1)))
    );
    assert_eq!(
        responses.lock().unwrap().len(),
        1,
        "rate limit must not issue another fetch"
    );
    let empty = fetch(NOW + 240).unwrap();
    assert_eq!(empty.coverage, FixtureCoverage::Complete);
    assert!(empty.records.is_empty());
    owner.set_sports_fixture_consent(FixtureConsent::Disabled);
    assert_eq!(
        owner.cached_sports_fixtures(&window(), NOW + 240),
        FixtureSnapshot::default()
    );
    assert_eq!(fetch(NOW + 241), Err(FixtureError::Unsupported));
}

#[test]
fn completion_survives_refreshes_and_new_windows_without_changing_kickoff() {
    let (_directory, owner, executor) = runtime();
    let scope = window();
    let shifted = FixtureWindow::new(
        scope.league().clone(),
        Interval::new(NOW - 60, NOW + ONE_DAY - 60).unwrap(),
    )
    .unwrap();
    let start = NOW + 1;
    let mut game = fixture("generated-overtime", start, Some(1));
    let live = parse_scoreboard(&json_board(vec![game.clone()], true), &scope).unwrap();
    let interval = live.records[0].event.interval.unwrap();
    let observed = interval.end() + 14 * 60;
    game["competitions"][0]["status"]["type"] = json!({"state": "post", "completed": true});
    let final_batch = parse_scoreboard(&json_board(vec![game.clone()], true), &scope).unwrap();
    let provider_end = observed - 30;
    game["competitions"][0]["endDate"] = iso(provider_end).into();
    let provider_batch = parse_scoreboard(&json_board(vec![game], true), &scope).unwrap();
    let responses = Arc::new(Mutex::new(VecDeque::from([
        Ok(live),
        Ok(final_batch.clone()),
        Ok(final_batch.clone()),
        Ok(provider_batch),
        Ok(final_batch),
    ])));
    allow(&owner, Script(responses));

    for (window, at, completed_at) in [
        (scope.clone(), observed - 60, None),
        (scope.clone(), observed, Some(observed)),
        (shifted.clone(), observed + 60, Some(observed)),
        (scope.clone(), observed + 900, Some(provider_end)),
        (shifted, observed + 960, Some(provider_end)),
    ] {
        let snapshot = executor
            .block_on(owner.refresh_sports_fixtures(window, at))
            .unwrap();
        assert_eq!(snapshot.records[0].event.interval, Some(interval));
        assert_eq!(snapshot.records[0].completed_at, completed_at, "at {at}");
    }
}

#[test]
fn a_full_partial_slate_replaces_retained_history_without_losing_fresh_games() {
    let (_directory, owner, executor) = runtime();
    let previous = parse_scoreboard(
        &json_board(vec![fixture("previous", NOW + 1, Some(0))], true),
        &window(),
    )
    .unwrap();
    let template = &previous.records[0];
    let fresh = FixtureBatch {
        records: (0..MAX_RECORDS)
            .map(|index| {
                let mut record = template.clone();
                let id = format!("generated-dense-{index}");
                record.identity.event = id.clone();
                record.event.key.0 = id;
                record
            })
            .collect(),
        coverage: FixtureCoverage::Partial,
    };
    let responses = Arc::new(Mutex::new(VecDeque::from([Ok(previous), Ok(fresh)])));
    allow(&owner, Script(responses));
    let fetch = |now| {
        executor
            .block_on(owner.refresh_sports_fixtures(window(), now))
            .unwrap()
    };
    assert_eq!(fetch(NOW).records.len(), 1);
    let updated = fetch(NOW + 60);
    assert_eq!(updated.coverage, FixtureCoverage::Partial);
    assert_eq!(updated.records.len(), MAX_RECORDS);
    assert!(
        updated
            .records
            .iter()
            .all(|record| record.identity.event.starts_with("generated-dense-"))
    );
}

#[test]
fn fixture_retry_after_is_bounded_and_disable_resets_transient_backoff() {
    let (_directory, owner, executor) = runtime();
    let oversized_delay = FixtureError::RateLimited(Duration::MAX);
    let empty = FixtureBatch {
        records: Vec::new(),
        coverage: FixtureCoverage::Complete,
    };
    let responses = Arc::new(Mutex::new(VecDeque::from([
        Err(oversized_delay.clone()),
        Err(oversized_delay),
        Ok(empty),
    ])));
    allow(&owner, Script(responses));
    let refresh = |now| executor.block_on(owner.refresh_sports_fixtures(window(), now));
    let maximum = 15 * 60;
    assert_eq!(
        refresh(NOW),
        Err(FixtureError::RateLimited(Duration::from_secs(maximum)))
    );
    assert_eq!(
        refresh(NOW + maximum as i64 - 1),
        Err(FixtureError::RateLimited(Duration::from_secs(1)))
    );
    assert_eq!(
        refresh(NOW + maximum as i64),
        Err(FixtureError::RateLimited(Duration::from_secs(maximum)))
    );
    owner.set_sports_fixture_consent(FixtureConsent::Disabled);
    owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    assert_eq!(
        refresh(NOW + maximum as i64).unwrap().coverage,
        FixtureCoverage::Complete
    );
}

struct Paused {
    calls: Arc<AtomicUsize>,
    started: std::sync::mpsc::Sender<()>,
}
impl FixtureProvider for Paused {
    fn leagues(&self) -> Vec<LeagueKey> {
        vec![window().league().clone()]
    }

    fn fixtures(
        &self,
        _: FixtureWindow,
        _: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.send(()).unwrap();
        Box::pin(std::future::pending())
    }
}

/// Never answers, and says how long a request may be held.
struct Held(Duration);
impl FixtureProvider for Held {
    fn leagues(&self) -> Vec<LeagueKey> {
        vec![window().league().clone()]
    }

    fn request_deadline(&self) -> Duration {
        self.0
    }

    fn fixtures(
        &self,
        _: FixtureWindow,
        _: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(std::future::pending())
    }
}

#[test]
fn a_held_request_ends_at_the_deadline_its_provider_names() {
    let (_directory, owner, executor) = runtime();
    let (started, _unread) = std::sync::mpsc::channel();
    assert_eq!(
        FixtureProvider::request_deadline(&Paused {
            calls: Arc::new(AtomicUsize::new(0)),
            started,
        }),
        cache::DEADLINE,
        "a provider that names no deadline keeps the cache's own"
    );
    let named = Duration::from_millis(50);
    allow(&owner, Held(named));
    let started = std::time::Instant::now();
    assert_eq!(
        executor.block_on(owner.refresh_sports_fixtures(window(), NOW)),
        Err(FixtureError::Transport)
    );
    let waited = started.elapsed();
    assert!(
        waited >= named,
        "the request ended before the deadline its provider names: {waited:?}"
    );
    assert!(
        waited < cache::DEADLINE / 2,
        "the request waited for the cache's deadline instead of the provider's: {waited:?}"
    );
}

#[test]
fn live_airing_proof_survives_refresh_handoff_until_the_schedule_changes() {
    use crate::inspection::{ChannelRef, SportsAiring, SportsEvidence};
    use crate::sports::{local, observe_fixtures, recheck_fixture, retrieval::Retrieval};
    use futures_channel::oneshot;
    use iptv_core::sports::WatchStatus;
    use iptv_library::SourceId;
    use iptv_providers::ContentId;

    struct ControlledRefresh {
        initial: FixtureBatch,
        next: Mutex<Option<oneshot::Receiver<FixtureBatch>>>,
        calls: AtomicUsize,
    }

    impl FixtureProvider for ControlledRefresh {
        fn leagues(&self) -> Vec<LeagueKey> {
            vec![window().league().clone()]
        }

        fn fixtures(
            &self,
            _: FixtureWindow,
            _: CancelToken,
        ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Box::pin(async { Ok(self.initial.clone()) });
            }
            let next = self.next.lock().unwrap().take().unwrap();
            Box::pin(async { next.await.map_err(|_| FixtureError::Transport) })
        }
    }

    let (_directory, owner, executor) = runtime();
    let scope = window();
    let batch = |kickoff| {
        parse_scoreboard(
            &json_board(vec![fixture("generated-live", kickoff, Some(0))], true),
            &scope,
        )
        .unwrap()
    };
    let (publish, receive) = oneshot::channel();
    allow(
        &owner,
        ControlledRefresh {
            initial: batch(NOW),
            next: Mutex::new(Some(receive)),
            calls: AtomicUsize::new(0),
        },
    );
    let mid_minute = NOW + 1;
    executor
        .block_on(owner.refresh_sports_fixtures(scope.clone(), mid_minute))
        .unwrap();

    let cache = &owner.sports_state().fixtures;
    let airing = SportsAiring {
        channel: ChannelRef {
            source: SourceId(1),
            content: ContentId::from_stored("generated-station"),
        },
        source_incarnation: "generated-lineup".into(),
        source_name: "Generated Guide".into(),
        channel_name: "Generated Arena".into(),
        station_name: Some("Generated Arena".into()),
        station: None,
        station_verified: true,
        from: NOW,
        to: NOW + 3_600,
        title: "Generated Northport @ Generated Lake City".into(),
        sub_title: None,
        category: String::new(),
        description: None,
        explicit_end: true,
        overlap_trimmed: false,
        broadcast: iptv_epg::Broadcast::Live,
        fresh_until: Some(NOW + 3_600),
        revision: "generated-listing".into(),
    };
    let project = |now| {
        let observed = observe_fixtures(cache, scope.interval(), now);
        let retrieval = Retrieval::new(observed.fresh_records());
        local::project_with_fixtures(
            SportsEvidence {
                airings: vec![airing.clone()],
                channels: Vec::new(),
                complete: true,
                stale: false,
                follows: Vec::new(),
            },
            scope.interval(),
            now,
            &retrieval,
            |_| true,
            |_| Ok::<_, std::convert::Infallible>(false),
        )
        .unwrap()
        .0
    };
    let initial = project(mid_minute);
    let original = &initial.options[0];
    assert_eq!(original.option.status, WatchStatus::Confirmed);
    let proof = original.proof().unwrap();
    assert!(proof.fixture.is_some());

    let first_tick = NOW + 60;
    let reused = executor
        .block_on(owner.refresh_sports_fixtures(scope.clone(), first_tick))
        .unwrap();
    assert_eq!(reused.observed_at, Some(mid_minute));
    let refresh_tick = NOW + 120;
    let first_query = project(refresh_tick);
    assert_eq!(
        first_query
            .options
            .first()
            .map(|choice| choice.option.status),
        Some(WatchStatus::Confirmed),
        "the ordinary minute-boundary query must keep the confirmed airing"
    );
    assert_eq!(
        owner
            .cached_sports_fixtures(&scope, mid_minute + 60)
            .records[0]
            .event
            .scores,
        None
    );
    let mut refresh = pin!(owner.refresh_sports_fixtures(scope.clone(), refresh_tick));
    let mut context = Context::from_waker(Waker::noop());
    assert!(refresh.as_mut().poll(&mut context).is_pending());
    assert!(recheck_fixture(cache, proof, refresh_tick + 7));
    assert!(!recheck_fixture(
        cache,
        proof,
        refresh_tick + super::cache::LIVE_PROOF_GRACE
    ));

    publish.send(batch(NOW + 60)).unwrap();
    assert!(block_on_ui(refresh).is_ok());
    assert!(!recheck_fixture(cache, proof, refresh_tick + 7));
}

#[test]
fn live_fixture_is_delayed_in_the_snapshot_during_the_proof_grace() {
    let (_directory, owner, executor) = runtime();
    let scope = window();
    let initial = parse_scoreboard(
        &json_board(vec![fixture("generated-delayed", NOW, Some(0))], true),
        &scope,
    )
    .unwrap();
    allow(
        &owner,
        Script(Arc::new(Mutex::new(VecDeque::from([Ok(initial)])))),
    );
    executor
        .block_on(owner.refresh_sports_fixtures(scope.clone(), NOW))
        .unwrap();

    let expired_at = NOW + 60;
    let snapshot = owner.cached_sports_fixtures(&scope, expired_at);
    assert_eq!(snapshot.coverage, FixtureCoverage::Stale);
    assert!(snapshot.records[0].event.scores.is_none());
    let observed = crate::sports::observe_fixtures(
        &owner.sports_state().fixtures,
        scope.interval(),
        expired_at,
    );
    assert_eq!(observed.fresh_records().count(), 1);
}

#[test]
fn failed_live_refresh_ends_the_proof_grace_immediately() {
    let (_directory, owner, executor) = runtime();
    let scope = window();
    let initial = parse_scoreboard(
        &json_board(vec![fixture("generated-live", NOW, Some(0))], true),
        &scope,
    )
    .unwrap();
    allow(
        &owner,
        Script(Arc::new(Mutex::new(VecDeque::from([
            Ok(initial),
            Err(FixtureError::Transport),
        ])))),
    );
    let refresh = |now| executor.block_on(owner.refresh_sports_fixtures(scope.clone(), now));
    refresh(NOW).unwrap();

    let next_minute = NOW + 60;
    let cache = &owner.sports_state().fixtures;
    let count_matches = || {
        let mut count = 0;
        cache.visit_fresh(&scope, next_minute, |_| count += 1);
        count
    };
    assert_eq!(count_matches(), 1);
    assert_eq!(refresh(next_minute), Err(FixtureError::Transport));
    assert_eq!(count_matches(), 0);
    assert_eq!(
        owner.cached_sports_fixtures(&scope, next_minute).coverage,
        FixtureCoverage::Stale
    );
}

#[test]
fn reopening_sports_cannot_restore_expired_live_proof_authority() {
    let (_directory, owner, executor) = runtime();
    let scope = window();
    let initial = parse_scoreboard(
        &json_board(vec![fixture("generated-live", NOW, Some(0))], true),
        &scope,
    )
    .unwrap();
    allow(
        &owner,
        SyntheticProvider::new(initial.records, initial.coverage),
    );
    executor
        .block_on(owner.refresh_sports_fixtures(scope.clone(), NOW))
        .unwrap();

    let next_minute = NOW + 60;
    let cache = &owner.sports_state().fixtures;
    assert_eq!(
        cache.get(&scope, next_minute).coverage,
        FixtureCoverage::Stale
    );
    let mut matchable = 0;
    cache.visit_fresh(&scope, next_minute, |_| matchable += 1);
    assert_eq!(matchable, 1);
    owner.set_sports_fixtures_visible(false);
    assert_eq!(
        cache.get(&scope, next_minute).coverage,
        FixtureCoverage::Stale
    );
    owner.set_sports_fixtures_visible(true);
    owner.preserve_sports_fixture_handoff(std::slice::from_ref(&scope), next_minute);
    assert_eq!(
        cache.get(&scope, next_minute).coverage,
        FixtureCoverage::Stale
    );
    cache.visit_fresh(&scope, next_minute, |_| {
        panic!("reopening Sports cannot reauthorize an old observation");
    });
}

#[test]
fn same_window_joins_one_fetch_and_background_retires_every_waiter() {
    let (_directory, owner, executor) = runtime();
    let calls = Arc::new(AtomicUsize::new(0));
    let (started, since_start) = std::sync::mpsc::channel();
    owner.set_synthetic_sports_provider(Some(Arc::new(Paused {
        calls: calls.clone(),
        started,
    })));
    owner.set_sports_fixtures_visible(true);
    assert!(owner.sports_fixture_provider_supported());
    assert!(!owner.sports_fixtures_enabled());
    assert_eq!(
        executor.block_on(owner.refresh_sports_fixtures(window(), NOW)),
        Err(FixtureError::Unsupported)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    let mut first = pin!(owner.refresh_sports_fixtures(window(), NOW));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    for _ in 0..32 {
        let mut abandoned = pin!(owner.refresh_sports_fixtures(window(), NOW));
        assert!(abandoned.as_mut().poll(&mut cx).is_pending());
    }
    let mut second = pin!(owner.refresh_sports_fixtures(window(), NOW));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    since_start.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    owner.set_sports_fixtures_visible(false);
    assert_eq!(block_on_ui(first), Err(FixtureError::Canceled));
    assert_eq!(
        second.as_mut().poll(&mut cx),
        Poll::Ready(Err(FixtureError::Canceled))
    );
    assert_eq!(
        owner.cached_sports_fixtures(&window(), NOW).coverage,
        FixtureCoverage::Unknown
    );
}

#[test]
fn mock_scoreboard_uses_bounded_public_identifiers_without_iptv_headers() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let listening = std::thread::spawn(move || {
        for status in [429, 200] {
            let (mut peer, _) = server.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
            let mut lines = BufReader::new(&peer).lines();
            let request = lines.next().unwrap().unwrap();
            assert!(
                request.starts_with("GET /apis/site/v2/sports/basketball/nba/scoreboard?dates="),
                "{request}"
            );
            assert!(request.contains("&limit=512"), "{request}");
            for header in lines
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
            {
                let header = header.to_ascii_lowercase();
                assert!(!header.starts_with("authorization:"));
                assert!(!header.starts_with("cookie:"));
                assert!(!header.starts_with("referer:"));
            }
            if status == 429 {
                peer.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                continue;
            }
            let body = json_board(Vec::new(), true);
            write!(
                peer,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            peer.write_all(&body).unwrap();
        }
    });
    let (_directory, owner, executor) = runtime();
    let local = ScoreboardMock::new(&crate::native::network::NativeNetwork, &origin).unwrap();
    assert!(
        ScoreboardMock::new(
            &crate::native::network::NativeNetwork,
            "https://public.invalid"
        )
        .is_err()
    );
    allow(&owner, local);
    assert_eq!(
        executor.block_on(owner.refresh_sports_fixtures(window(), NOW)),
        Err(FixtureError::RateLimited(Duration::from_secs(120)))
    );
    assert_eq!(
        executor.block_on(owner.refresh_sports_fixtures(window(), NOW + 119)),
        Err(FixtureError::RateLimited(Duration::from_secs(1)))
    );
    let empty = executor
        .block_on(owner.refresh_sports_fixtures(window(), NOW + 120))
        .unwrap();
    assert_eq!(empty.coverage, FixtureCoverage::Complete);
    listening.join().unwrap();
}

#[test]
fn espn_discovers_by_day_and_shares_only_same_league_days_and_team_directory() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut game = fixture("daily-game", NOW + 600, Some(0));
    let kickoff = chrono::DateTime::from_timestamp(NOW + 600, 0)
        .unwrap()
        .format("%Y-%m-%dT%H:%MZ")
        .to_string();
    game["date"] = json!(kickoff);
    game["competitions"][0]["date"] = json!(kickoff);
    game["competitions"][0]["competitors"][1]["team"]["displayName"] = json!("Northport");
    let mut football = game.clone();
    football["competitions"][0]["competitors"][0]["team"]["displayName"] = json!("High Plains");
    football["competitions"][0]["competitors"][1]["team"]["displayName"] = json!("Ridgefield");
    let scoreboard = json_board(vec![game], true);
    let football_scoreboard = json_board(vec![football], true);
    let teams = json!({"sports": [{"leagues": [{"teams": [
        {"team": {"id": "b", "displayName": "Generated Directory City", "abbreviation": "GDC",
            "logos": [{"href": "https://art.synthetic.invalid/b-directory.png", "rel": ["dark"]}]}},
        {"team": {"id": "a", "displayName": "Northport", "abbreviation": "NP"}}
    ]}]}]})
    .to_string();
    let football_teams = json!({"sports": [{"leagues": [{"teams": [
        {"team": {"id": "b", "displayName": "High Plains", "abbreviation": "HP",
            "logo": "https://art.synthetic.invalid/high-plains.png"}},
        {"team": {"id": "a", "displayName": "Ridgefield", "abbreviation": "RF"}}
    ]}]}]})
    .to_string();
    let address = server.local_addr().unwrap();
    let leagues = [
        ("nba", "basketball/nba", ""),
        ("nfl", "football/nfl", ""),
        ("ncaaf", "football/college-football", "&groups=80"),
        ("premier-league", "soccer/eng.1", ""),
    ];
    let (directory, owner, _executor) = runtime();
    let adapter = super::espn::Espn::for_loopback(
        &crate::native::network::NativeNetwork,
        owner.services(),
        address,
    );
    owner.sports_state().fixtures.install(Arc::new(adapter));
    owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    owner.set_sports_fixtures_visible(true);
    assert!(
        owner.configure_espn_sports(),
        "existing synthetic setup wins"
    );
    let enabled: Vec<_> = owner
        .sports_fixture_windows(window().interval())
        .into_iter()
        .map(|scope| scope.league().0.clone())
        .collect();
    assert_eq!(enabled, leagues.map(|(key, _, _)| key.to_owned()));
    for league in iptv_core::sports::leagues::LEAGUES {
        if !enabled.iter().any(|key| key == league.key) {
            let paused =
                FixtureWindow::new(LeagueKey(league.key.into()), window().interval()).unwrap();
            assert_eq!(
                block_on_ui(owner.refresh_sports_fixtures(paused, NOW)),
                Err(FixtureError::Unsupported),
                "{} is paused",
                league.key
            );
        }
    }

    let server = std::thread::spawn(move || {
        let mut requests = std::collections::BTreeSet::new();
        for _ in 0..4 * leagues.len() {
            let (mut peer, _) = server.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut lines = BufReader::new(&peer).lines();
            let request = lines.next().unwrap().unwrap();
            assert!(requests.insert(request.clone()), "duplicate {request}");
            for header in lines
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
            {
                let header = header.to_ascii_lowercase();
                assert!(!header.starts_with("authorization:"));
                assert!(!header.starts_with("cookie:"));
                assert!(!header.starts_with("referer:"));
            }
            let body = match (
                request.contains("/sports/football/nfl/"),
                request.contains("/teams?limit=40 "),
            ) {
                (true, true) => football_teams.as_bytes(),
                (true, false) => football_scoreboard.as_slice(),
                (false, true) => teams.as_bytes(),
                (false, false) => scoreboard.as_slice(),
            };
            write!(
                peer,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            peer.write_all(body).unwrap();
        }
        requests
    });

    let first = block_on_ui(owner.refresh_sports_fixtures(window(), NOW)).unwrap();
    assert_eq!(first.coverage, FixtureCoverage::Partial);
    assert_eq!(first.records.len(), 1);
    let record = &first.records[0];
    assert_eq!(record.event.interval.unwrap().start(), NOW + 600);
    assert_eq!(
        record.event.participants[0].key,
        TeamKey("nba:northport".into())
    );
    assert_eq!(
        record.event.participants[1].key,
        TeamKey("fixture:espn:basketball:nba:b".into())
    );
    assert_eq!(
        record.event.participants[1].name,
        "Generated Directory City"
    );
    assert_eq!(record.event.scores, Some([0, 3]));
    assert_eq!(record.logos.len(), 1);
    assert!(record.logos[0].href.ends_with("/b.png"));
    assert_eq!(record.directory_logos.len(), 1);
    assert!(record.directory_logos[0].href.ends_with("/b-directory.png"));
    assert_eq!(record.directory_logos[0].variant.as_deref(), Some("dark"));

    let nfl = FixtureWindow::new(LeagueKey("nfl".into()), window().interval()).unwrap();
    let other = block_on_ui(owner.refresh_sports_fixtures(nfl.clone(), NOW)).unwrap();
    assert_eq!(other.coverage, FixtureCoverage::Partial);
    let football = &other.records[0];
    assert_eq!(football.identity.sport, "football");
    assert_ne!(football.event.key, record.event.key);
    assert_eq!(football.event.participants[0].key.0, "nfl:ridgefield");
    assert_eq!(football.event.participants[1].key.0, "nfl:high-plains");
    assert!(
        football.directory_logos[0]
            .href
            .ends_with("/high-plains.png")
    );

    for &(league, path, _) in &leagues[2..] {
        let league = LeagueKey(league.to_owned());
        let scope = FixtureWindow::new(league.clone(), window().interval()).unwrap();
        let expanded = block_on_ui(owner.refresh_sports_fixtures(scope, NOW)).unwrap();
        assert_eq!(expanded.coverage, FixtureCoverage::Partial);
        assert_eq!(expanded.records.len(), 1);
        let normalized = &expanded.records[0];
        assert_eq!(normalized.identity.sport, path.split_once('/').unwrap().0);
        assert_eq!(normalized.identity.league, league.0);
        let event = &normalized.event;
        assert_eq!(event.league, league);
        assert_ne!(event.key, record.event.key);
        assert!(event.participants.iter().all(|team| {
            team.key.0.starts_with("fixture:espn:") && team.key.league() == Some(&league.0)
        }));
    }

    let scope = FixtureWindow::new(
        window().league().clone(),
        Interval::new(NOW + 300, NOW + ONE_DAY - 300).unwrap(),
    )
    .unwrap();
    let second = block_on_ui(owner.refresh_sports_fixtures(scope.clone(), NOW + 1)).unwrap();
    assert_eq!(first.records, second.records);

    assert!(owner.flush_files(Duration::from_secs(3)));
    drop(owner);
    let restarted = Runtime::new(Ports::new(directory.path().into(), |_| {
        Ok(DatabaseKey::from_bytes([0x36; 32]))
    }));
    restarted.start_services();
    let adapter = super::espn::Espn::for_loopback(
        &crate::native::network::NativeNetwork,
        restarted.services(),
        address,
    );
    restarted.sports_state().fixtures.install(Arc::new(adapter));
    restarted.set_sports_fixture_consent(FixtureConsent::OptedIn);
    restarted.set_sports_fixtures_visible(true);
    let scopes = [scope.clone(), window(), nfl];
    block_on_ui(restarted.restore_sports_fixtures(&scopes, NOW + 2));
    let cached = restarted.cached_sports_fixtures(&scope, NOW + 2);
    assert_eq!(cached.coverage, FixtureCoverage::Partial);
    assert_eq!(cached.records, first.records);
    let reused = block_on_ui(restarted.refresh_sports_fixtures(scope.clone(), NOW + 2)).unwrap();
    assert_eq!(reused, cached);
    let overlapping = restarted.cached_sports_fixtures(&window(), NOW + 2);
    assert_eq!(overlapping.coverage, FixtureCoverage::Stale);
    assert_eq!(
        overlapping.records[0].directory_logos,
        record.directory_logos
    );
    assert!(overlapping.records[0].event.scores.is_none());
    restarted.set_sports_fixture_consent(FixtureConsent::Disabled);
    assert!(restarted.flush_files(Duration::from_secs(3)));
    assert!(!directory.path().join("sports-espn-nba.json").exists());
    assert!(!directory.path().join("sports-espn-nfl.json").exists());

    let requests = server.join().unwrap();
    for (_, path, group) in leagues {
        for date in ["20261106", "20261107", "20261108"] {
            assert!(requests.iter().any(|request| {
                request.contains(&format!(
                    "/sports/{path}/scoreboard?dates={date}&limit={}{group} ",
                    if group == "&groups=50" { 128 } else { 64 }
                ))
            }));
        }
        assert!(
            requests
                .iter()
                .any(|request| request.contains(&format!("/sports/{path}/teams?limit=40 ")))
        );
    }
}

#[test]
fn backward_clock_forces_refresh_and_partial_history_has_a_retention_limit() {
    let (_directory, owner, executor) = runtime();
    let complete = parse_scoreboard(
        &json_board(vec![fixture("x", NOW + 1, Some(0))], true),
        &window(),
    )
    .unwrap();
    let partial = FixtureBatch {
        records: Vec::new(),
        coverage: FixtureCoverage::Partial,
    };
    let responses = Arc::new(Mutex::new(VecDeque::from([
        Ok(complete.clone()),
        Ok(complete),
        Ok(partial),
    ])));
    allow(&owner, Script(responses.clone()));
    let refresh = |now| executor.block_on(owner.refresh_sports_fixtures(window(), now));
    assert_eq!(refresh(NOW).unwrap().records.len(), 1);
    assert_eq!(refresh(NOW - 1).unwrap().observed_at, Some(NOW - 1));
    let after_retention = NOW + 14 * ONE_DAY;
    let updated = refresh(after_retention).unwrap();
    assert_eq!(updated.coverage, FixtureCoverage::Partial);
    assert!(updated.records.is_empty());
    assert!(responses.lock().unwrap().is_empty());
}

#[test]
fn conflicting_upstream_id_outside_requested_range_cannot_certify_coverage() {
    let inside = fixture("reused", NOW + 1, Some(0));
    let outside = fixture("reused", NOW - 1, Some(0));
    let batch = parse_scoreboard(&json_board(vec![inside, outside], true), &window()).unwrap();
    assert_eq!(batch.coverage, FixtureCoverage::Partial);
    assert!(batch.records.is_empty());
}

struct TwoWindowDenial {
    denied: FixtureWindow,
    late: Mutex<Option<futures_channel::oneshot::Receiver<FixtureBatch>>>,
    started: std::sync::mpsc::Sender<()>,
}

impl FixtureProvider for TwoWindowDenial {
    fn leagues(&self) -> Vec<LeagueKey> {
        vec![window().league().clone()]
    }

    fn fixtures(
        &self,
        window: FixtureWindow,
        _: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        if window == self.denied {
            return Box::pin(async { Err(FixtureError::Unsupported) });
        }
        let late = self.late.lock().unwrap().take().unwrap();
        self.started.send(()).unwrap();
        Box::pin(async move { late.await.map_err(|_| FixtureError::Canceled) })
    }
}

#[test]
fn provider_denial_retires_other_windows_and_prevents_late_publication() {
    use futures_channel::oneshot;

    let (_directory, owner, executor) = runtime();
    let initial = window();
    let late = FixtureWindow::new(
        initial.league().clone(),
        Interval::new(NOW + ONE_DAY, NOW + 2 * ONE_DAY).unwrap(),
    )
    .unwrap();
    let (reply, receive) = oneshot::channel();
    let (started, since_start) = std::sync::mpsc::channel();
    allow(
        &owner,
        TwoWindowDenial {
            denied: initial.clone(),
            late: Mutex::new(Some(receive)),
            started,
        },
    );
    let mut first = pin!(owner.refresh_sports_fixtures(late.clone(), NOW));
    let mut joined = pin!(owner.refresh_sports_fixtures(late.clone(), NOW));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(joined.as_mut().poll(&mut cx).is_pending());
    since_start.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(
        executor.block_on(owner.refresh_sports_fixtures(initial, NOW)),
        Err(FixtureError::Unsupported),
    );
    assert!(!owner.sports_fixtures_enabled());
    owner.set_sports_fixture_consent(FixtureConsent::Disabled);
    owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    assert!(
        !owner.sports_fixtures_enabled(),
        "denial survives consent edits"
    );
    // A canceled worker may already have dropped its end of the response.
    let _ = reply.send(FixtureBatch {
        records: Vec::new(),
        coverage: FixtureCoverage::Complete,
    });
    assert_eq!(block_on_ui(first), Err(FixtureError::Canceled));
    assert_eq!(
        joined.as_mut().poll(&mut cx),
        Poll::Ready(Err(FixtureError::Canceled))
    );
    assert_eq!(
        owner.cached_sports_fixtures(&late, NOW).coverage,
        FixtureCoverage::Unsupported
    );
}

#[test]
fn fixture_windows_respect_rollout_consent_and_hub_scope() {
    let (_directory, owner, _executor) = runtime();
    assert!(owner.configure_espn_sports());
    let interval = window().interval();
    let keys = |windows: Vec<FixtureWindow>| {
        windows
            .into_iter()
            .map(|window| window.league.0)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        keys(owner.sports_fixture_windows(interval)),
        ["nba", "nfl", "ncaaf", "premier-league"],
    );
    for (opt_in, selected, score, league_follow, team_follow, expected) in [
        (false, None, None, None, None, &[][..]),
        (false, Some("nfl"), None, None, None, &[]),
        (true, None, None, None, None, &["nba", "nfl"]),
        (true, Some("ncaaf"), None, None, None, &["ncaaf"]),
        (
            true,
            Some("premier-league"),
            None,
            Some("nfl"),
            None,
            &["premier-league"],
        ),
        (true, Some("mlb"), None, None, None, &[]),
        (true, Some("generated-league"), None, None, None, &[]),
        (
            true,
            None,
            None,
            Some("ncaaf"),
            None,
            &["ncaaf", "nba", "nfl"],
        ),
        (
            true,
            None,
            None,
            None,
            Some("ncaaf/generated"),
            &["ncaaf", "nba", "nfl"],
        ),
        (
            true,
            None,
            None,
            None,
            Some("ncaaf:generated"),
            &["ncaaf", "nba", "nfl"],
        ),
        (
            true,
            None,
            None,
            None,
            Some("fixture:espn:soccer:premier-league:generated"),
            &["premier-league", "nba", "nfl"],
        ),
        (
            true,
            None,
            Some("premier-league"),
            Some("ncaaf"),
            None,
            &["premier-league", "ncaaf", "nba", "nfl"],
        ),
        (
            true,
            None,
            Some("ncaaf"),
            Some("ncaaf"),
            None,
            &["ncaaf", "nba", "nfl"],
        ),
        (
            true,
            None,
            Some("generated-league"),
            Some("mlb"),
            Some("generated-league:team"),
            &["nba", "nfl"],
        ),
        (
            false,
            None,
            Some("ncaaf"),
            Some("premier-league"),
            None,
            &[],
        ),
    ] {
        owner.set_sports_fixture_consent(if opt_in {
            FixtureConsent::OptedIn
        } else {
            FixtureConsent::Disabled
        });
        let follows = crate::sports::SportsFollows {
            leagues: league_follow
                .map(|key| LeagueKey(key.into()))
                .into_iter()
                .collect(),
            teams: team_follow
                .map(|key| TeamKey(key.into()))
                .into_iter()
                .collect(),
        };
        let selected = selected.map(|key| LeagueKey(key.into()));
        let score_league = score.map(|key| LeagueKey(key.into()));
        let scope = selected.as_ref().map_or(
            FixtureScope::Overview {
                score_league: score_league.as_ref(),
                follows: &follows,
            },
            FixtureScope::League,
        );
        assert_eq!(
            keys(owner.sports_fixture_windows_for(interval, scope)),
            expected,
            "consent={opt_in}, selected={selected:?}, score={score:?}, follows={follows:?}",
        );
    }
}

#[test]
fn fixture_window_cap_reserves_requested_and_followed_leagues_before_defaults() {
    let (_directory, owner, _executor) = runtime();
    let provider = SyntheticProvider::new(Vec::new(), FixtureCoverage::Complete);
    assert!(provider.leagues().is_empty());
    let requested = LeagueKey("premier-league".into());
    let followed: Vec<_> = (0..MAX_LEAGUES - 2)
        .map(|index| LeagueKey(format!("generated-{index:02}")))
        .collect();
    let defaults = [LeagueKey("nba".into()), LeagueKey("nfl".into())];
    allow(
        &owner,
        provider.with_leagues(
            followed
                .iter()
                .chain(&defaults)
                .chain([&requested])
                .cloned(),
        ),
    );
    let interval = window().interval();
    assert_eq!(
        owner.sports_fixture_windows(interval).len(),
        MAX_LEAGUES + 1
    );
    let selected = owner.sports_fixture_windows_for(interval, FixtureScope::League(&requested));
    assert_eq!(
        selected,
        [FixtureWindow::new(requested.clone(), interval).unwrap()]
    );
    let follows = crate::sports::SportsFollows {
        leagues: followed.iter().cloned().collect(),
        ..Default::default()
    };
    let windows = owner.sports_fixture_windows_for(
        interval,
        FixtureScope::Overview {
            score_league: Some(&requested),
            follows: &follows,
        },
    );
    let expected: Vec<_> = [&requested]
        .into_iter()
        .chain(&followed)
        .chain(&defaults[..1])
        .collect();
    assert_eq!(
        windows
            .iter()
            .map(FixtureWindow::league)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn espn_enforces_per_league_query_and_response_budgets_over_loopback() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    let (_directory, owner, executor) = runtime();
    for (league, path, group, limit, count, padding, accepted) in [
        ("nba", "basketball/nba", "", 64, 65, 0, false),
        (
            "ncaaf",
            "football/college-football",
            "&groups=80",
            64,
            1,
            1 << 20,
            false,
        ),
        (
            "ncaab",
            "basketball/mens-college-basketball",
            "&groups=50",
            128,
            65,
            1 << 20,
            true,
        ),
        (
            "ncaawb",
            "basketball/womens-college-basketball",
            "&groups=50",
            128,
            129,
            0,
            false,
        ),
    ] {
        executor.block_on(async {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let adapter = super::espn::Espn::for_loopback(
                &crate::native::network::NativeNetwork,
                owner.services(),
                server.local_addr().unwrap(),
            )
            .for_coverage();
            let mut body = json_board(
                (0..count).map(|index| fixture(&index.to_string(), NOW + 1, None)).collect(),
                false,
            );
            body.resize(body.len() + padding, b' ');
            let teams = br#"{"sports":[{"leagues":[{"teams":[{"team":{"id":"b","displayName":"Generated Directory"}}]}]}]}"#;
            let requests = Arc::new(Mutex::new(Vec::new()));
            let seen = requests.clone();
            let serve = tokio::spawn(async move {
                loop {
                    let (peer, _) = server.accept().await.unwrap();
                    let mut peer = BufReader::new(peer);
                    let mut request = String::new();
                    peer.read_line(&mut request).await.unwrap();
                    let mut headers = peer.lines();
                    while headers.next_line().await.unwrap().is_some_and(|line| !line.is_empty()) {}
                    let response = if request.contains("/teams?") { teams } else { body.as_slice() };
                    seen.lock().unwrap().push(request);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len(),
                    );
                    let mut peer = headers.into_inner();
                    if peer.write_all(header.as_bytes()).await.is_ok() {
                        // The client can close as soon as it sees an over-budget response.
                        let _ = peer.write_all(response).await;
                    }
                }
            });
            let scope = FixtureWindow::new(LeagueKey(league.into()), window().interval()).unwrap();
            let actual = adapter.fixtures(scope, CancelToken::new()).await;
            serve.abort();
            let _ = serve.await;
            let requests = requests.lock().unwrap();
            let mut expected: Vec<_> = [NOW - ONE_DAY, NOW, NOW + ONE_DAY]
                .into_iter()
                .map(|time| {
                    let date = chrono::DateTime::from_timestamp(time, 0).unwrap().format("%Y%m%d");
                    format!("GET /apis/site/v2/sports/{path}/scoreboard?dates={date}&limit={limit}{group} HTTP/1.1\r\n")
                })
                .collect();
            if accepted {
                expected.push(format!("GET /apis/site/v2/sports/{path}/teams?limit=40 HTTP/1.1\r\n"));
                let batch = actual.unwrap();
                assert_eq!(batch.coverage, FixtureCoverage::Partial);
                assert_eq!(batch.records.len(), count);
                assert_eq!(batch.records[0].event.participants[1].name, "Generated Directory");
            } else {
                assert_eq!(actual, Err(FixtureError::LimitExceeded), "{league}");
            }
            let mut actual = requests.clone();
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected, "{league}");
        });
    }
}

#[test]
fn only_current_complete_cache_entries_project_their_exact_interval() {
    use crate::inspection::InspectionControl;

    let (_directory, owner, executor) = runtime();
    let scope = window();
    let query = |interval, now| {
        block_on_ui(owner.query_sports(interval, now, InspectionControl::default())).unwrap()
    };
    for coverage in [FixtureCoverage::Partial, FixtureCoverage::Complete] {
        allow(
            &owner,
            SyntheticProvider::new(Vec::new(), coverage).with_leagues([scope.league().clone()]),
        );
        executor
            .block_on(owner.refresh_sports_fixtures(scope.clone(), NOW))
            .unwrap();
        let expected = if coverage == FixtureCoverage::Complete {
            BTreeMap::from([(scope.league().clone(), scope.interval())])
        } else {
            BTreeMap::new()
        };
        assert_eq!(
            query(scope.interval(), NOW).complete_fixture_windows(),
            &expected
        );
        let shifted = Interval::new(scope.interval().start() + 1, scope.interval().end()).unwrap();
        assert!(query(shifted, NOW).complete_fixture_windows().is_empty());
        assert!(
            query(scope.interval(), NOW + ONE_DAY)
                .complete_fixture_windows()
                .is_empty()
        );
    }
}

#[test]
fn fixture_only_reminder_requires_coverage_at_the_kickoff() {
    use crate::inspection::InspectionControl;

    let (_directory, owner, executor) = runtime();
    let span = window();
    let records = parse_scoreboard(
        &json_board(vec![fixture("boundary", NOW + 1, None)], true),
        &span,
    )
    .unwrap()
    .records;
    let starts_after_kickoff = FixtureWindow::new(
        span.league().clone(),
        Interval::new(NOW + 2, span.interval().end()).unwrap(),
    )
    .unwrap();
    let key = records[0].event.key.clone();
    allow(
        &owner,
        SyntheticProvider::new(records, FixtureCoverage::Complete),
    );
    for (scope, authorized) in [(starts_after_kickoff, false), (span, true)] {
        executor
            .block_on(owner.refresh_sports_fixtures(scope.clone(), NOW))
            .unwrap();
        let snapshot =
            block_on_ui(owner.query_sports(scope.interval(), NOW, InspectionControl::default()))
                .unwrap();
        assert!(snapshot.fixture_event_keys().contains(&key));
        assert_eq!(snapshot.reminder_event_keys().contains(&key), authorized);
    }
}

#[test]
fn startup_fixture_scope_includes_each_opted_in_saved_team_league() {
    let (_directory, owner, _executor) = runtime();
    let league = |key: &str| LeagueKey(key.into());
    let interval = window().interval();
    let keys = ["nba", "ncaaf", "nfl", "premier-league"];
    let provider = SyntheticProvider::new(Vec::new(), FixtureCoverage::Complete)
        .with_leagues(keys.map(league));
    allow(&owner, provider);

    for key in keys {
        let follows = crate::sports::SportsFollows {
            leagues: keys.map(league).into(),
            teams: [TeamKey(format!("{key}/generated-town"))].into(),
        };
        assert_eq!(
            owner.sports_fixture_windows_for(interval, FixtureScope::Startup(&follows)),
            [FixtureWindow::new(league(key), interval).unwrap()],
            "{key}"
        );
        owner.set_sports_fixture_consent(FixtureConsent::Disabled);
        assert!(
            owner
                .sports_fixture_windows_for(interval, FixtureScope::Startup(&follows))
                .is_empty()
        );
        owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
    }
}
