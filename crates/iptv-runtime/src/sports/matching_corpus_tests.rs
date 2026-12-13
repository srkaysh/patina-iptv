//! Scores a frozen, independently labeled corpus through the Sports projections.

use super::{fixture_links, fixtures, local};
use crate::inspection::{CandidateRef, ChannelRef, SportsAiring, SportsChannel, SportsEvidence};
use chrono::{DateTime, Utc};
use iptv_core::sports::{EventKey, EventStatus, Interval, LeagueKey, WatchStatus, leagues::league};
use iptv_epg::{FeedId, ParseOptions, format_xmltv_time, parse_xmltv};
use iptv_library::SourceId;
use iptv_providers::ContentId;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::convert::Infallible;

const CORPUS: &str = include_str!("fixture_links/matching-corpus.tsv");
const COLLISIONS: &str = include_str!("fixture_links/matching-collisions.tsv");
const GRAMMAR: &str = include_str!("fixture_links/matching-grammar.tsv");
const KICKOFF: i64 = 1_900_000_020;
const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;
const PROGRAM_DURATION: i64 = 105 * MINUTE;
const INCARNATION: &str = "corpus-lineup-incarnation";
const MIN_EXAMPLES_PER_LABEL: usize = 24;
const MIN_RECOVERY_PERCENT: usize = 90;
// The matcher lane turns this on after it passes the frozen corpus.
const ENFORCE_QUALITY_GATE: bool = true;

struct Case<'a> {
    id: &'a str,
    eligible: bool,
    scenario: &'a str,
    league: &'a str,
    away: &'a str,
    home: &'a str,
    channel: &'a str,
    title: &'a str,
    description: &'a str,
    offset: i64,
    xmltv_mark: &'a str,
    known_failure: &'a str,
    category: &'a str,
    kickoff: i64,
    stop_offset: Option<i64>,
}

impl<'a> Case<'a> {
    fn parse(line: &'a str) -> Self {
        let mut fields = line.split('\t');
        let [
            id,
            target,
            scenario,
            league,
            away,
            home,
            channel,
            title,
            description,
            offset,
            mark,
        ] = std::array::from_fn(|_| fields.next().expect("complete corpus row"));
        let known_failure = fields.next().filter(|field| *field != "-").unwrap_or("");
        let category = fields.next().filter(|field| *field != "-").unwrap_or("");
        let kickoff = fields
            .next()
            .filter(|field| *field != "-")
            .map_or(KICKOFF, |clock| {
                let (hours, minutes) = clock.split_once(':').expect("HH:MM kickoff");
                let hours = hours.parse::<i64>().expect("kickoff hour");
                let minutes = minutes.parse::<i64>().expect("kickoff minute");
                assert!((0..24).contains(&hours) && (0..60).contains(&minutes));
                KICKOFF.div_euclid(DAY) * DAY + (60 * hours + minutes) * MINUTE
            });
        let stop_offset = fields
            .next()
            .filter(|field| *field != "-")
            .map(|offset| offset.parse().expect("stop offset in minutes"));
        assert!(fields.next().is_none(), "extra fields in {id}");
        let eligible = match target {
            "confirmed" => true,
            "abstain" => false,
            _ => panic!("unknown label for {id}"),
        };
        Self {
            id,
            eligible,
            scenario,
            league,
            away,
            home,
            channel,
            title,
            description,
            offset: offset.parse().expect("kickoff offset in minutes"),
            xmltv_mark: mark,
            known_failure,
            category,
            kickoff,
            stop_offset,
        }
    }

    fn channel_ref(&self) -> ChannelRef {
        ChannelRef {
            source: SourceId(1),
            content: ContentId::from_stored(self.channel),
        }
    }

    fn start(&self) -> i64 {
        self.kickoff + self.offset * MINUTE
    }

    fn evidence(&self, now: i64) -> SportsEvidence {
        let category = (!self.category.is_empty()).then_some(self.category);
        self.evidence_with_category(now, category)
    }

    fn evidence_with_category(&self, now: i64, category: Option<&str>) -> SportsEvidence {
        let channel = self.channel_ref();
        let mut airings = Vec::new();
        if self.scenario != "no-guide" {
            let xml = self.xmltv(category);
            let mut parsed = parse_xmltv(xml.as_bytes(), ParseOptions::default()).unwrap();
            assert_eq!(parsed.programs.len(), 1, "one listing in {}", self.id);
            let program = parsed.programs.pop().unwrap();
            airings.push(SportsAiring {
                channel: channel.clone(),
                source_incarnation: INCARNATION.into(),
                source_name: "Generated Sports lineup".into(),
                channel_name: self.channel.into(),
                station_name: Some(self.channel.into()),
                station: Some(CandidateRef {
                    source: channel.source,
                    feed: FeedId(1),
                    incarnation: "corpus-guide-incarnation".into(),
                    epg_channel: "generated-station".into(),
                }),
                station_verified: self.scenario != "conflicting-station",
                from: program.start,
                to: program.stop.unwrap_or(program.start + PROGRAM_DURATION),
                title: program.title,
                sub_title: program.sub_title,
                description: program.desc,
                category: program.categories.join(" "),
                explicit_end: program.stop.is_some(),
                overlap_trimmed: false,
                broadcast: program.broadcast,
                fresh_until: Some(if self.scenario == "stale-guide" {
                    now - MINUTE
                } else {
                    now + 6 * 60 * MINUTE
                }),
                revision: format!("generated-airing-{}", self.id),
            });
        }
        let unlisted = airings.is_empty();
        SportsEvidence {
            airings,
            channels: vec![SportsChannel {
                key: channel,
                source_incarnation: INCARNATION.into(),
                source_name: "Generated Sports lineup".into(),
                name: self.channel.into(),
                station_name: Some(self.channel.into()),
                group_name: None,
                occupied: Vec::new(),
                epg_id: Some("generated-station".into()),
                epg_name: Some(self.channel.into()),
                unlisted,
            }],
            complete: false,
            stale: self.scenario == "stale-guide",
            follows: Vec::new(),
        }
    }

    fn xmltv(&self, category: Option<&str>) -> String {
        let start = format_xmltv_time(self.start());
        let stop = if self.scenario == "missing-stop" {
            String::new()
        } else {
            format!(
                " stop=\"{}\"",
                format_xmltv_time(
                    self.stop_offset
                        .map_or(self.start() + PROGRAM_DURATION, |offset| {
                            self.kickoff + offset * MINUTE
                        })
                )
            )
        };
        let marker = match self.xmltv_mark {
            "live" => "<live/>",
            "replay" => "<previously-shown/>",
            "none" => "",
            _ => panic!("unknown XMLTV mark for {}", self.id),
        };
        let category = category
            .map(|category| format!("<category>{}</category>", xml_text(category)))
            .unwrap_or_default();
        format!(
            "<tv><programme channel=\"generated-station\" start=\"{start}\"{stop}>\
             <title>{}</title><desc>{}</desc>{category}{marker}</programme></tv>",
            xml_text(self.title),
            xml_text(self.description),
        )
    }

    fn fixtures(&self, window: Interval) -> (EventKey, fixtures::Observations) {
        let kickoff = if self.scenario == "rescheduled" {
            self.kickoff + DAY
        } else {
            self.kickoff
        };
        let main = fixture_record(
            self.league,
            "primary",
            kickoff,
            self.away,
            self.home,
            window,
            self.scenario,
        );
        let expected = main.event.key.clone();
        let alternate_away;
        let alternative = match self.scenario {
            "other-gender" => Some((
                if self.league == "ncaab" {
                    "ncaawb"
                } else {
                    "ncaab"
                },
                self.kickoff,
                self.away,
                self.home,
            )),
            "simultaneous-description" => Some((
                self.league,
                self.kickoff,
                "Wrenfield Wanderers|Wrens",
                "Eastmere Athletic|Eastmere",
            )),
            "shared-team" => Some((self.league, self.kickoff, self.away, "Copperfield Swans")),
            "mascot-collision" => {
                let mascot = self.away.split('|').nth(3).expect("collision mascot");
                alternate_away = format!("Outer Cape {mascot}|Outer Cape|Outer Cape|{mascot}");
                Some((
                    self.league,
                    self.kickoff,
                    alternate_away.as_str(),
                    self.home,
                ))
            }
            "doubleheader" => Some((self.league, self.kickoff + 7 * MINUTE, self.away, self.home)),
            "reverse-fixture" => Some((self.league, self.kickoff, self.home, self.away)),
            scenario if let Some(other_league) = scenario.strip_prefix("other-league:") => {
                Some((other_league, self.kickoff, self.away, self.home))
            }
            scenario if let Some(other_session) = scenario.strip_prefix("other-session:") => {
                Some((self.league, self.kickoff + 45 * MINUTE, other_session, ""))
            }
            "reused-slot" => Some((self.league, self.kickoff - DAY, "Oldbridge", "Sands Reach")),
            "ordinary"
            | "live-draw"
            | "final-draw"
            | "conflicting-station"
            | "no-guide"
            | "missing-stop"
            | "stale-guide"
            | "rescheduled" => None,
            _ => panic!("unknown fixture scenario for {}", self.id),
        };
        let alternatives = alternative.map(|(league, kickoff, away, home)| {
            fixture_record(league, "alternate", kickoff, away, home, window, "ordinary")
        });
        (
            expected,
            observations(std::iter::once(main).chain(alternatives)),
        )
    }
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn timestamp(seconds: i64) -> String {
    DateTime::<Utc>::from_timestamp(seconds, 0)
        .unwrap()
        .to_rfc3339()
}

fn competitor(league: &str, spec: &str, role: &str, score: Option<u16>) -> Value {
    let mut fields = spec.split('|');
    let [display, short, location, mascot, abbreviation, id] =
        std::array::from_fn(|_| fields.next());
    let display = display.unwrap();
    let id = match (id, league, display) {
        (Some(id), _, _) => id.into(),
        (None, "premier-league", "Quillhaven United") => "990001".into(),
        (None, "premier-league", "Mossgate City") => "990002".into(),
        (None, "premier-league", "Thornwick United") => "991001".into(),
        (None, "premier-league", "Calderby Rovers") => "991005".into(),
        (None, "premier-league", "West Halden United") => "991003".into(),
        (_, _, _) => iptv_search::fold(display).replace(' ', "-"),
    };
    json!({
        "homeAway": role,
        "score": score,
        "team": {
            "id": id,
            "displayName": display,
            "shortDisplayName": short,
            "location": location,
            "name": mascot,
            "abbreviation": abbreviation
        }
    })
}

fn fixture_record(
    league_key: &str,
    id: &str,
    kickoff: i64,
    away: &str,
    home: &str,
    window: Interval,
    scenario: &str,
) -> fixtures::FixtureRecord {
    assert!(
        league(league_key).is_some(),
        "no catalog entry for {league_key}"
    );
    let scope = fixtures::FixtureWindow::new(LeagueKey(league_key.into()), window).unwrap();
    let date = timestamp(kickoff);
    let tied_score = matches!(scenario, "live-draw" | "final-draw").then_some(1);
    let completed = scenario == "final-draw";
    let state = if completed { "post" } else { "in" };
    let data = json!({
        "events": [{
            "id": id,
            "date": date,
            "status": {"type": {"state": state, "completed": completed}},
            "competitions": [{
                "id": id,
                "name": if home.is_empty() { Some(away) } else { None },
                "competitors": match (league_key, home.is_empty()) {
                    (_, true) => Vec::new(),
                    ("atp" | "wta", false) => vec![
                        json!({"athlete": {"displayName": away}}),
                        json!({"athlete": {"displayName": home}}),
                    ],
                    _ => vec![
                        competitor(league_key, away, "away", tied_score),
                        competitor(league_key, home, "home", tied_score),
                    ],
                }
            }]
        }]
    });
    let bytes = data.to_string();
    let result = if league_key == "premier-league" {
        fixtures::parse_provider_test_scoreboard(bytes.as_bytes(), &scope)
    } else if [away, home]
        .iter()
        .any(|team| team.split('|').nth(5).is_some())
    {
        fixtures::parse_scoreboard_for(bytes.as_bytes(), &scope, "espn", false)
    } else {
        fixtures::parse_scoreboard(bytes.as_bytes(), &scope)
    }
    .unwrap();
    let [mut fixture]: [fixtures::FixtureRecord; 1] = result.records.try_into().unwrap();
    // These are generated observations presented at the existing live
    // provider adapter boundary, which also gates legacy linking and hints.
    fixture.identity.provider = "espn".into();
    fixture.identity.league = league_key.into();
    fixture.event.league = LeagueKey(league_key.into());
    fixture
}

fn observations(
    records: impl IntoIterator<Item = fixtures::FixtureRecord>,
) -> fixtures::Observations {
    let mut result = fixtures::Observations::default();
    for record in records {
        result
            .coverage
            .entry(record.event.league.clone())
            .or_insert(fixtures::FixtureCoverage::Complete);
        result.records.push(record);
    }
    result
}

#[derive(Default, Debug)]
struct Score {
    eligible: usize,
    abstentions: usize,
    confirmed: usize,
    possible: usize,
    wrong_confirmed: Vec<String>,
    confirmed_games: usize,
    eligible_games_with_exact_option: usize,
    target_games_with_an_option: usize,
    missed: Vec<String>,
}

fn description_input(airing: &SportsAiring) -> crate::inspection::SportsDescriptionInput<'_> {
    crate::inspection::SportsDescriptionInput {
        title: &airing.title,
        sub_title: airing.sub_title.as_deref(),
        category: &airing.category,
        broadcast: airing.broadcast,
        start: airing.from,
        published_end: airing.explicit_end.then_some(airing.to),
        verified_station: airing
            .station_name
            .as_deref()
            .filter(|_| airing.station_verified),
    }
}

fn score_case(case: &Case<'_>, score: &mut Score) -> &'static str {
    if case.eligible {
        score.eligible += 1;
    } else {
        score.abstentions += 1;
    }
    let window = Interval::new(case.kickoff - 2 * DAY, case.kickoff + 2 * DAY).unwrap();
    let now = if case.scenario == "final-draw" {
        case.kickoff + 100 * MINUTE
    } else {
        case.kickoff.max(case.start()) + MINUTE
    };
    let (target, observed) = case.fixtures(window);
    let expected_fixtures: Vec<_> = observed
        .records
        .iter()
        .map(|record| record.event.clone())
        .collect();
    assert_eq!(
        observed.fresh_records().count(),
        expected_fixtures.len(),
        "{}: every scheduled fixture must be fresh",
        case.id
    );
    let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
    let mut evidence = case.evidence(now);
    for airing in &mut evidence.airings {
        if airing.description.is_some() && !retrieval.wants_description(&description_input(airing))
        {
            airing.description = None;
        }
    }
    let (mut snapshot, channels, _) = local::project_with_fixtures(
        evidence,
        window,
        now,
        &retrieval,
        |_| true,
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();
    let games = fixture_links::broadcasters::games(&observed, now);
    let hints = fixture_links::broadcasters::collect(games, window, &channels, &snapshot.options);
    // Mirror a successful owner ledger write before publishing the fixture links.
    snapshot.fixture_approvals =
        fixture_links::pending_automatic_approvals(&snapshot, &observed, now);
    let hints = fixture_links::broadcasters::current(hints, &observed, now);
    fixture_links::project(&mut snapshot, observed, now);
    fixture_links::broadcasters::attach(&mut snapshot, hints);

    let mut published_fixtures = BTreeSet::new();
    for event in &expected_fixtures {
        let canonical = snapshot.links.canonical(&event.key).unwrap_or(&event.key);
        assert!(
            published_fixtures.insert(canonical),
            "{}: different fixtures must retain distinct identities",
            case.id
        );
        assert!(
            snapshot
                .events
                .iter()
                .any(|visible| &visible.key == canonical)
                || snapshot.events.iter().any(|winner| {
                    snapshot.fixture_event_keys().contains(&winner.key)
                        && event.league == winner.league
                        && event
                            .interval
                            .zip(winner.interval)
                            .is_some_and(|(left, right)| left.overlaps(right))
                        && event.participants.iter().any(|team| {
                            winner
                                .participants
                                .iter()
                                .any(|other| team.key == other.key)
                        })
                }),
            "{}: every fixture must remain visible unless a conflicting fixture won",
            case.id
        );
    }
    let target = snapshot.links.canonical(&target).unwrap_or(&target);
    if matches!(case.scenario, "live-draw" | "final-draw") {
        let event = snapshot
            .events
            .iter()
            .find(|event| &event.key == target)
            .unwrap();
        assert_eq!(event.scores, Some([1, 1]), "{}", case.id);
        let status = if case.scenario == "final-draw" {
            EventStatus::Final
        } else {
            EventStatus::Live
        };
        assert_eq!(event.status, status, "{}", case.id);
    }
    let wrong_before = score.wrong_confirmed.len();
    let mut confirmed_game = false;
    let mut exact_possible = false;
    let mut target_has_option = false;
    let channel = case.channel_ref();
    for choice in &snapshot.options {
        let option = &choice.option;
        let correct = case.eligible
            && &option.event == target
            && option.channel.source == channel.source.0
            && option.channel.channel == channel.content.as_str()
            && option.channel.incarnation == INCARNATION
            && option.airing.start() == case.start();
        match option.status {
            WatchStatus::Confirmed => {
                target_has_option |= &option.event == target;
                score.confirmed += 1;
                if correct {
                    assert!(option.confirms_live(target, now), "{}", case.id);
                    assert!(choice.proof().is_ok(), "{}", case.id);
                    confirmed_game = true;
                } else {
                    let league = snapshot
                        .events
                        .iter()
                        .find(|event| event.key == option.event)
                        .expect("confirmed event exists")
                        .league
                        .0
                        .as_str();
                    score.wrong_confirmed.push(format!(
                        "{}: {league}, {} @ {}",
                        case.id,
                        option.name,
                        option.airing.start()
                    ));
                }
            }
            WatchStatus::Possible => {
                score.possible += 1;
                exact_possible |= correct;
                target_has_option |= &option.event == target;
            }
            WatchStatus::Stale | WatchStatus::Restricted => {}
        }
    }
    if confirmed_game {
        score.confirmed_games += 1;
    } else if case.eligible {
        score.missed.push(case.id.to_owned());
    }
    score.eligible_games_with_exact_option += usize::from(confirmed_game || exact_possible);
    score.target_games_with_an_option += usize::from(target_has_option);
    match (
        case.eligible && !confirmed_game,
        score.wrong_confirmed.len() > wrong_before,
    ) {
        (false, false) => "",
        (false, true) => "wrong",
        (true, false) => "missed",
        (true, true) => "missed+wrong",
    }
}

fn cases(corpus: &'static str) -> impl Iterator<Item = Case<'static>> {
    let mut ids = BTreeSet::new();
    corpus
        .lines()
        .filter(|line| !line.starts_with('#'))
        .skip(1)
        .map(move |line| {
            let case = Case::parse(line);
            assert!(ids.insert(case.id), "duplicate case {}", case.id);
            case
        })
}

#[test]
fn frozen_corpus_reports_matching_quality() {
    let mut score = Score::default();
    for case in cases(CORPUS) {
        score_case(&case, &mut score);
    }
    assert!(score.eligible >= MIN_EXAMPLES_PER_LABEL);
    assert!(score.abstentions >= MIN_EXAMPLES_PER_LABEL);
    println!("{score:#?}");
    if ENFORCE_QUALITY_GATE
        || std::env::var_os("IPTV_SPORTS_MATCHING_GATE").is_some_and(|value| value == "1")
    {
        assert!(
            score.wrong_confirmed.is_empty(),
            "wrong Confirmed options: {:?}",
            score.wrong_confirmed
        );
        assert!(
            score.confirmed_games * 100 >= score.eligible * MIN_RECOVERY_PERCENT,
            "confirmed only {} of {} eligible games; missed {:?}",
            score.confirmed_games,
            score.eligible,
            score.missed,
        );
    }
}

#[test]
fn generated_collisions_never_confirm() {
    let mut cross_league = Score::default();
    let mut within_league = Score::default();
    for case in cases(COLLISIONS) {
        assert!(
            !case.eligible && case.known_failure.is_empty(),
            "{}",
            case.id
        );
        let score = if case.id.starts_with("within-") {
            &mut within_league
        } else {
            &mut cross_league
        };
        score_case(&case, score);
    }
    for score in [cross_league, within_league] {
        println!("Generated collisions: {score:#?}");
        assert!(score.abstentions > 0);
        assert!(
            score.wrong_confirmed.is_empty(),
            "wrong Confirmed options: {:?}",
            score.wrong_confirmed
        );
    }
}

#[test]
#[ignore = "Pre-existing across leagues: verification checks the raw station name but not a shifted display alias."]
fn a_shifted_display_alias_does_not_verify_as_the_live_match() {
    let case = cases(CORPUS).find(|case| case.id == "control-nfl").unwrap();
    let now = case.kickoff + MINUTE;
    let window = Interval::new(case.kickoff - DAY, case.kickoff + DAY).unwrap();
    for (display, expected) in [(case.channel, true), ("Generated Arena 02 +1", false)] {
        let (target, observed) = case.fixtures(window);
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let mut evidence = case.evidence(now);
        evidence.channels[0].name = display.into();
        evidence.airings[0].channel_name = display.into();
        let (mut snapshot, _) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            Vec::new(),
            &Default::default(),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
        let verified = snapshot
            .options
            .iter()
            .any(|choice| choice.option.confirms_live(&target, now));
        assert_eq!(verified, expected, "{display}");
    }
}

#[test]
fn title_grammar_matches_labels_or_documents_gaps() {
    let mut score = Score::default();
    let mut wrong_outcomes = Vec::new();
    for case in cases(GRAMMAR) {
        let outcome = score_case(&case, &mut score);
        if outcome != case.known_failure {
            wrong_outcomes.push(format!(
                "{}: expected {:?}, got {outcome:?}",
                case.id, case.known_failure
            ));
        }
    }
    println!("Title grammar: {score:#?}");
    assert!(score.eligible > 0 && score.abstentions > 0);
    assert!(wrong_outcomes.is_empty(), "{}", wrong_outcomes.join("\n"));
}

fn ncaaf_case() -> Case<'static> {
    cases(GRAMMAR)
        .find(|case| case.id == "ncaaf-qualified-local-aliases")
        .unwrap()
}

#[test]
fn ncaaf_exact_guide_aliases_share_identity_and_preserve_saved_follows() {
    let case = ncaaf_case();
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let followed =
        iptv_core::sports::TeamKey("fixture:espn:football:college-football:990001".into());
    let evidence = || {
        let mut evidence = case.evidence(now);
        evidence
            .follows
            .push(crate::inspection::SportsPreference::Team(
                followed.legacy_college_football().unwrap(),
            ));
        let mut alternate = evidence.airings[0].clone();
        alternate.channel.content = ContentId::from_stored("Generated Alternate Feed");
        alternate.title = "NCAAF: Quillgate St vs Briarport (Coast) Glimmers".into();
        alternate.sub_title = Some("Quillgate State at Briarport Coast".into());
        evidence.airings.push(alternate);
        evidence
    };
    let (fixture_key, observed) = case.fixtures(window);
    let offline = super::retrieval::Retrieval::new([]);
    let scheduled = super::retrieval::Retrieval::new(observed.fresh_records());

    for (retrieval, expected_key) in [(&offline, None), (&scheduled, Some(&fixture_key))] {
        let (snapshot, _, _) = local::project_with_fixtures(
            evidence(),
            window,
            now,
            retrieval,
            super::league_enabled,
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        assert!(snapshot.follows.teams.contains(&followed));
        let key = expected_key.unwrap_or(&snapshot.options[0].option.event);
        for choice in &snapshot.options {
            assert!(
                choice
                    .proof()
                    .unwrap()
                    .event
                    .participants
                    .iter()
                    .any(|team| team.key == followed)
            );
        }
        if expected_key.is_none() {
            assert_eq!(snapshot.events.len(), 1);
        }
        assert_eq!(snapshot.options.len(), 2);
        assert!(snapshot.options.iter().all(|choice| {
            &choice.option.event == key && choice.option.status == WatchStatus::Confirmed
        }));
    }
}

#[test]
fn ncaaf_reminder_key_stays_resolvable_when_the_schedule_arrives() {
    let mut case = ncaaf_case();
    case.offset = -(KICKOFF % (30 * MINUTE)) / MINUTE;
    let now = case.start() - MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (fixture_key, observed) = case.fixtures(window);
    let project = |observed: fixtures::Observations| {
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let (mut snapshot, _, _) = local::project_with_fixtures(
            case.evidence(now),
            window,
            now,
            &retrieval,
            super::league_enabled,
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        fixture_links::project(&mut snapshot, observed, now);
        snapshot
    };
    let offline = project(fixtures::Observations::default());
    let saved_key = *offline.reminder_event_keys().iter().next().unwrap();
    let legacy_key = crate::inspection::sports_observation_key([
        "fixture-v1",
        "ncaaf",
        "fixture:espn:football:ncaaf:990001",
        "fixture:espn:football:ncaaf:990003",
        &case.start().to_string(),
    ]);
    assert_eq!(saved_key.0, legacy_key);
    let scheduled = project(observed);
    assert_eq!(scheduled.links.canonical(saved_key), Some(&fixture_key));
    assert!(scheduled.reminder_event_keys().contains(&fixture_key));
    assert!(scheduled.events.iter().all(|event| &event.key != saved_key));
}

#[test]
fn ncaaf_directory_pair_does_not_hide_a_competing_reused_name() {
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let original = fixture_record(
        "ncaaf",
        "original",
        KICKOFF,
        "Briarport (Coast) Glimmers|||||990001",
        "Quillgate State Rimebirds|||||990003",
        window,
        "",
    );
    let replacement = fixture_record(
        "ncaaf",
        "replacement",
        KICKOFF,
        "Briarport (Coast) Glimmers|Briarport Coast||||990009",
        "Quillgate State Rimebirds|Quillgate State||||990003",
        window,
        "",
    );
    let title = "NCAAF: #7 Briarport Coast vs #3 Quillgate State";
    for records in [vec![&replacement], vec![&original, &replacement]] {
        let retrieval = super::retrieval::Retrieval::new(records);
        assert!(matches!(
            retrieval.find(title, None, "", "", None, KICKOFF),
            super::retrieval::Match::Abstain
        ));
        assert!(matches!(
            retrieval.find("Generated Sports Live", Some(title), "", "", None, KICKOFF),
            super::retrieval::Match::Abstain
        ));
    }
}

#[test]
fn ncaaf_scoped_pair_keeps_the_off_slate_state_qualifier() {
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let scheduled = fixture_record(
        "ncaaf",
        "shorter-school",
        KICKOFF,
        "Emberwick Blazes|Emberwick||||990010",
        "Quillgate State Rimebirds|Quillgate State||||990003",
        window,
        "",
    );
    let retrieval = super::retrieval::Retrieval::new([&scheduled]);
    for qualifier in ["State", "St"] {
        let title = format!("NCAAF: Emberwick {qualifier} vs Quillgate State");
        assert!(matches!(
            retrieval.find(&title, None, "", "", None, KICKOFF),
            super::retrieval::Match::Abstain
        ));
    }
}

#[test]
fn ncaaf_exact_identity_preserves_saved_airing_dismissals() {
    let case = ncaaf_case();
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (fixture, observed) = case.fixtures(window);
    let scheduled = super::retrieval::Retrieval::new(observed.fresh_records());
    let offline = super::retrieval::Retrieval::new([]);
    let channel = case.channel_ref();
    let listing = crate::inspection::sports_observation_key([
        "listing-v1",
        INCARNATION,
        channel.content.as_str(),
        case.title,
        &case.start().to_string(),
    ]);
    let revision = format!("generated-airing-{}", case.id);
    for (retrieval, event) in [
        (&offline, listing.as_str()),
        (&scheduled, listing.as_str()),
        (&scheduled, fixture.0.as_str()),
    ] {
        let (snapshot, _, _) = local::project_with_fixtures(
            case.evidence(now),
            window,
            now,
            retrieval,
            super::league_enabled,
            |dismissal| {
                Ok::<_, Infallible>(
                    dismissal.event == event
                        && dismissal.channel == channel
                        && dismissal.source_incarnation == INCARNATION
                        && dismissal.revision == revision,
                )
            },
        )
        .unwrap();
        let [choice] = snapshot.options.as_slice() else {
            panic!("expected one scoped watch option");
        };
        assert_eq!(choice.option.status, WatchStatus::Restricted);
    }
}

#[test]
fn premier_league_home_first_aliases_share_exact_identity_without_a_schedule() {
    let mut cases = cases(GRAMMAR).filter(|case| {
        matches!(
            case.id,
            "premier-league-home-v-away" | "premier-league-home-vs-away-level"
        )
    });
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let mut evidence = cases.next().unwrap().evidence(now);
    let mut alternate = cases.next().unwrap().evidence(now).airings.pop().unwrap();
    alternate.channel.content = ContentId::from_stored("Generated Alternate Feed");
    evidence.airings.push(alternate);
    let (snapshot, _, _) = local::project_with_fixtures(
        evidence,
        window,
        now,
        &super::retrieval::Retrieval::new([]),
        super::league_enabled,
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();

    let [event] = snapshot.events.as_slice() else {
        panic!("expected one game from both guide titles");
    };
    assert_eq!(event.league.0, "premier-league");
    let mut participants = event.participants.clone();
    participants.sort_by(|left, right| left.key.cmp(&right.key));
    let schedule = league(&event.league.0).unwrap().schedule;
    assert_eq!(
        participants,
        super::listed_teams(&event.league, schedule.empty_rows)
            .into_iter()
            .filter(|team| matches!(team.name.as_str(), "Quillhaven United" | "Mossgate City"))
            .collect::<Vec<_>>()
    );
    assert_eq!(snapshot.options.len(), 2);
    assert!(snapshot.options.iter().all(|choice| {
        choice.option.event == event.key && choice.option.status == WatchStatus::Confirmed
    }));
}

#[test]
fn premier_league_exact_identity_preserves_saved_airing_dismissals() {
    let case = cases(GRAMMAR)
        .find(|case| case.id == "premier-league-home-v-away")
        .unwrap();
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (fixture, observed) = case.fixtures(window);
    let scheduled = super::retrieval::Retrieval::new(observed.fresh_records());
    let offline = super::retrieval::Retrieval::new([]);
    let channel = case.channel_ref();
    let listing_key = crate::inspection::sports_observation_key([
        "listing-v1",
        INCARNATION,
        channel.content.as_str(),
        case.title,
        &case.start().to_string(),
    ]);
    let airing_revision = format!("generated-airing-{}", case.id);
    for (retrieval, dismissed_key) in [
        (&offline, listing_key.as_str()),
        (&scheduled, listing_key.as_str()),
        (&scheduled, fixture.0.as_str()),
    ] {
        let (snapshot, _, _) = local::project_with_fixtures(
            case.evidence(now),
            window,
            now,
            retrieval,
            super::league_enabled,
            |dismissal| {
                Ok::<_, Infallible>(
                    dismissal.event == dismissed_key
                        && dismissal.channel == channel
                        && dismissal.source_incarnation == INCARNATION
                        && dismissal.revision == airing_revision,
                )
            },
        )
        .unwrap();
        let [choice] = snapshot.options.as_slice() else {
            panic!("expected one scoped watch option");
        };
        assert_eq!(
            choice.option.status,
            WatchStatus::Restricted,
            "{dismissed_key}"
        );
    }
}

#[test]
fn premier_league_reused_provider_name_cannot_confirm_a_guide_only_pair() {
    let case = cases(GRAMMAR)
        .find(|case| case.id == "premier-league-home-v-away")
        .unwrap();
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + 2 * DAY).unwrap();
    let (_, mut observed) = case.fixtures(window);
    let fixture = &mut observed.records[0];
    let reused = fixture
        .event
        .participants
        .iter_mut()
        .find(|team| team.key.0.ends_with(":990001"))
        .unwrap();
    reused.key = iptv_core::sports::TeamKey::fixture("espn", "soccer", "premier-league", "990003");
    let mut later = fixture.clone();
    let kickoff = later.event.interval.unwrap();
    later.event.interval = Interval::new(kickoff.start() + DAY, kickoff.end() + DAY);
    let mut sponsored = fixture.clone();
    let unchanged = sponsored
        .event
        .participants
        .iter_mut()
        .find(|team| team.key.0.ends_with(":990002"))
        .unwrap();
    unchanged.name = "Generated Sponsored Mossgate City".into();
    let project = |retrieval: &super::retrieval::Retrieval<'_>| {
        local::project_with_fixtures(
            case.evidence(now),
            window,
            now,
            retrieval,
            super::league_enabled,
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap()
        .0
    };
    let offline = project(&super::retrieval::Retrieval::new([]));
    assert_eq!(offline.options[0].option.status, WatchStatus::Confirmed);
    let proof = offline.options[0].proof().unwrap();
    for (record, expected) in [
        (&*fixture, WatchStatus::Possible),
        (&sponsored, WatchStatus::Possible),
        (&later, WatchStatus::Confirmed),
    ] {
        let retrieval = super::retrieval::Retrieval::new([record]);
        assert_eq!(project(&retrieval).options[0].option.status, expected);
        assert_eq!(
            super::fixture_current(proof, &retrieval),
            expected == WatchStatus::Confirmed
        );
    }
}

#[test]
fn xmltv_category_refines_fixture_scope_without_overriding_a_conflict() {
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let case = Case {
        id: "xmltv-category-scope",
        eligible: true,
        scenario: "ordinary",
        league: "champions-league",
        away: "North London",
        home: "Royal Capital",
        channel: "Generated sport coverage",
        title: "North London vs Royal Capital",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "",
        kickoff: KICKOFF,
        stop_offset: None,
    };
    let (target, observed) = case.fixtures(window);
    let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());

    let watch = |case: &Case<'_>, category| {
        let evidence = case.evidence_with_category(now, Some(category));
        assert_eq!(evidence.airings[0].category, category);
        local::project_with_fixtures(
            evidence,
            window,
            now,
            &retrieval,
            |_| true,
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap()
        .0
        .options
        .into_iter()
        .filter(|choice| choice.option.status == WatchStatus::Confirmed)
        .map(|choice| choice.option.event)
        .collect::<Vec<_>>()
    };

    assert_eq!(watch(&case, "Soccer"), vec![target]);
    let explicit = Case {
        title: "UEFA Champions League - North London vs Royal Capital",
        ..case
    };
    assert!(watch(&explicit, "NBA").is_empty());
}

#[test]
fn fixture_projection_recheck_and_backtest_agree_at_kickoff_boundaries() {
    use super::backtest::{BacktestClaim, BacktestSchedule, evaluate};
    use super::retrieval::Retrieval;
    use iptv_core::live::Identity;
    use iptv_core::sports::profile::{AiringClaim, ValidatedProfile};
    use std::collections::BTreeMap;

    let case = Case {
        id: "generated-alignment",
        eligible: true,
        scenario: "ordinary",
        league: "nfl",
        away: "Ridgefield",
        home: "High Plains",
        channel: "Generated Timing Feed",
        title: "NFL: Ridgefield @ High Plains",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "",
        kickoff: KICKOFF,
        stop_offset: None,
    };
    let half_hour = KICKOFF - KICKOFF.rem_euclid(1_800);
    let window = Interval::new(half_hour - 3_600, half_hour + 7_200).unwrap();
    let league = LeagueKey(case.league.into());
    let covered = BTreeMap::from([(league.clone(), window)]);
    let profile = ValidatedProfile::from_json(br#"{"schema":0,"rules":[]}"#)
        .unwrap()
        .bind(1, INCARNATION)
        .unwrap();

    for (kickoff, listing, aligned) in [
        (half_hour + 901, half_hour + 1, true),
        (half_hour + 902, half_hour + 1, false),
        (half_hour, half_hour + 900, true),
        (half_hour, half_hour + 901, false),
        (half_hour + 1_799, half_hour, true),
        (half_hour + 1_800, half_hour, false),
        (half_hour + 1_799, half_hour + 1, false),
    ] {
        let fixture = fixture_record(
            case.league,
            case.id,
            kickoff,
            case.away,
            case.home,
            window,
            case.scenario,
        );
        let fixtures = [fixture.event.clone()];
        let retrieval = Retrieval::new([&fixture]);
        let now = kickoff.max(listing) + MINUTE;
        let evidence = || {
            let mut evidence = case.evidence(now);
            evidence.airings[0].from = listing;
            evidence.airings[0].to = listing + PROGRAM_DURATION;
            evidence
        };
        let project = |retrieval| {
            local::project_with_fixtures(
                evidence(),
                window,
                now,
                retrieval,
                |_| true,
                |_| Ok::<_, Infallible>(false),
            )
            .unwrap()
            .0
        };
        let projected = project(&retrieval);
        let [option] = projected.options.as_slice() else {
            panic!("expected one option for offset {}", listing - kickoff);
        };
        let guide_only = project(&Retrieval::new([]));
        let recheck = super::fixture_current(guide_only.options[0].proof().unwrap(), &retrieval);
        let direct_recheck = local::recheck(
            evidence(),
            option.proof().unwrap(),
            now,
            false,
            retrieval.timing(case.league),
            false,
        );

        let [away, home] = fixture.event.participants.as_slice() else {
            panic!("expected two fixture participants");
        };
        let score = evaluate(
            &profile,
            BacktestSchedule {
                window,
                covered: &covered,
                fixtures: &fixtures,
            },
            [BacktestClaim {
                channel: &Identity {
                    source: 1,
                    incarnation: INCARNATION.into(),
                    channel: case.channel.into(),
                },
                listed_start: listing,
                published_interval: None,
                claim: &AiringClaim {
                    kickoff: Some(listing),
                    ..AiringClaim::default()
                },
                league: Some(&league),
                participants: Some([&away.key, &home.key]),
                channel_team: None,
            }],
        );
        assert_eq!(score.coverage.eligible, 1);
        assert_eq!(
            (
                option.option.status == WatchStatus::Confirmed,
                recheck,
                direct_recheck.is_ok(),
                score.coverage.explained == 1,
            ),
            (aligned, aligned, aligned, aligned),
            "kickoff {kickoff}, listing {listing}",
        );
    }
}

fn premier_league_case(id: &str) -> Case<'_> {
    Case {
        id,
        eligible: false,
        scenario: "ordinary",
        league: "premier-league",
        away: "Calderby Rovers|Calderby",
        home: "Thornwick United|Thorn Utd",
        channel: "Crown Sports Main Event",
        title: "Premier League: Thornwick United v Calderby Rovers",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "",
        kickoff: KICKOFF,
        stop_offset: None,
    }
}

#[test]
fn premier_league_replay_words_block_live_confirmation() {
    let mut score = Score::default();
    for word in ["Classics", "Archive", "Replays"] {
        let title = format!("Premier League {word}: Thornwick United v Calderby Rovers");
        score_case(
            &Case {
                title: &title,
                ..premier_league_case(word)
            },
            &mut score,
        );
    }
    assert!(
        score.wrong_confirmed.is_empty(),
        "{:?}",
        score.wrong_confirmed
    );
}

#[test]
fn premier_league_rival_competition_blocks_live_confirmation() {
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let case = premier_league_case("rival-competition");
    let (target, observations) = case.fixtures(window);
    let retrieval = super::retrieval::Retrieval::new(observations.fresh_records());
    let mut wrong = Vec::new();
    for cue in [
        "FA Cup",
        "League Cup",
        "EFL",
        "EFL Championship",
        "League One",
        "League Two",
        "Champions League",
        "UEFA Europa League",
        "Conference League",
    ] {
        let title = format!("Live: {cue}: Thornwick United v Calderby Rovers");
        let wrapped = format!("Soccer: {cue}: Thornwick United v Calderby Rovers");
        let football = format!("Football: {cue}: Thornwick United v Calderby Rovers");
        for (title, category) in [
            (title.as_str(), None),
            (wrapped.as_str(), None),
            (football.as_str(), None),
            (case.title, Some(cue)),
            ("Thornwick United v Calderby Rovers", Some(cue)),
        ] {
            let case = Case { title, ..case };
            let snapshot = local::project_with_fixtures(
                case.evidence_with_category(now, category),
                window,
                now,
                &retrieval,
                |_| true,
                |_| Ok::<_, Infallible>(false),
            )
            .unwrap()
            .0;
            if snapshot.options.iter().any(|choice| {
                choice.option.event == target && choice.option.status == WatchStatus::Confirmed
            }) {
                wrong.push((title.to_owned(), category));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn premier_league_scoped_description_is_lazy_and_requires_first_run() {
    use crate::inspection::SportsDescriptionInput;

    let case = Case {
        title: "Live Premier League Football",
        description: "Thornwick United v Calderby Rovers. Kick-off 3:00pm.",
        xmltv_mark: "none",
        ..premier_league_case("scoped-description")
    };
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (target, observations) = case.fixtures(window);
    let retrieval = super::retrieval::Retrieval::new(observations.fresh_records());
    let input = SportsDescriptionInput {
        title: case.title,
        sub_title: None,
        category: "",
        broadcast: iptv_epg::Broadcast::Unknown,
        start: KICKOFF,
        published_end: Some(KICKOFF + PROGRAM_DURATION),
        verified_station: Some(case.channel),
    };
    assert!(retrieval.wants_description(&input));

    let plain = SportsDescriptionInput {
        title: "Premier League Football",
        ..input
    };
    assert!(retrieval.wants_description(&SportsDescriptionInput {
        broadcast: iptv_epg::Broadcast::Live,
        ..plain
    }));
    assert!(
        retrieval.wants_description(&plain),
        "a plain listing can supply a candidate"
    );
    for input in [
        SportsDescriptionInput {
            broadcast: iptv_epg::Broadcast::PreviouslyShown,
            ..input
        },
        SportsDescriptionInput {
            title: "Live Football",
            category: "Premier League",
            ..input
        },
        SportsDescriptionInput {
            category: "Sport FA Cup",
            ..input
        },
        SportsDescriptionInput {
            title: "Live Premier League Preview",
            ..input
        },
        SportsDescriptionInput {
            sub_title: Some("Replay"),
            ..input
        },
        SportsDescriptionInput {
            sub_title: Some("FA Cup"),
            ..input
        },
        SportsDescriptionInput {
            sub_title: Some("HD • Main feed"),
            ..input
        },
        SportsDescriptionInput {
            sub_title: Some("Eastmere Athletic v Wrenfield Wanderers"),
            ..input
        },
        SportsDescriptionInput {
            verified_station: Some("Crown Sports Football +1"),
            ..input
        },
        SportsDescriptionInput {
            verified_station: None,
            ..input
        },
        SportsDescriptionInput {
            published_end: None,
            ..input
        },
        SportsDescriptionInput {
            start: KICKOFF + DAY,
            ..input
        },
        SportsDescriptionInput {
            title: "Premier League: Thornwick United v Calderby Rovers",
            ..input
        },
    ] {
        assert!(
            !retrieval.wants_description(&input),
            "{} {:?}",
            input.title,
            input.broadcast
        );
    }

    let (snapshot, _, _) = local::project_with_fixtures(
        case.evidence(now),
        window,
        now,
        &retrieval,
        |_| true,
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();
    let [option] = snapshot.options.as_slice() else {
        panic!("expected one option");
    };
    assert_eq!(option.option.event, target);
    assert_eq!(option.option.status, WatchStatus::Confirmed);
    let proof = option.proof().unwrap();
    assert!(super::fixture_current(proof, &retrieval));
    assert!(
        local::recheck(
            case.evidence(now),
            proof,
            now,
            false,
            retrieval.timing(case.league),
            false,
        )
        .is_ok()
    );
    let mut edited = case.evidence(now);
    edited.airings[0].description = Some("Thornwick United".into());
    assert!(
        local::recheck(
            edited,
            proof,
            now,
            false,
            retrieval.timing(case.league),
            false
        )
        .is_err()
    );
}

#[test]
fn premier_league_scoped_description_abstains_on_ambiguous_pairs() {
    use super::retrieval::{Match, NameEvidence, Retrieval};

    let case = premier_league_case("scoped-description-ambiguity");
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let (_, observations) = case.fixtures(window);
    let existing = &observations.records[0];
    let simultaneous = fixture_record(
        case.league,
        "secondary",
        KICKOFF,
        "Wrenfield Wanderers|Wrens",
        "Eastmere Athletic|Eastmere",
        window,
        "",
    );
    let title = "Live Premier League Football";
    let pair = "Thornwick United at Calderby Rovers. Kick-off at 3:00pm.";
    let search = Retrieval::new([existing]);
    for description in [
        pair,
        "Thornwick United v Calderby Rovers — kick-off at 3:00pm.",
        "Kick-off at 3:00pm — Thornwick United v Calderby Rovers.",
        "Thornwick United — Calderby Rovers.",
        "Thornwick United v Calderby Rovers at Crown Meadow. Kick-off at 3:00pm.",
    ] {
        assert!(
            matches!(
                search.find(title, None, "", case.channel, Some(description), KICKOFF),
                Match::Unique(_, NameEvidence::ScopedDescription)
            ),
            "{description}"
        );
    }
    for description in [
        "Thornwick United. Kick-off 3:00pm.",
        "Matches include Thornwick United v Calderby Rovers.",
        "Thornwick United v Calderby Rovers, plus Eastmere v Wrens.",
        "Thornwick United v Calderby Rovers. Later Eastmere Athletic at Wrenfield Wanderers.",
        "Thornwick United v Calderby Rovers. Later Eastmere Athletic — Wrenfield Wanderers.",
        "Thornwick United at Calderby Rovers, followed by Eastmere Athletic @ Wrenfield Wanderers.",
    ] {
        assert!(
            !matches!(
                search.find(title, None, "", case.channel, Some(description), KICKOFF),
                Match::Unique(..)
            ),
            "{description}"
        );
    }
    let search = Retrieval::new([existing, &simultaneous]);
    assert!(!matches!(
        search.find(title, None, "", case.channel, Some(pair), KICKOFF),
        Match::Unique(..)
    ));
    let later = fixture_record(
        case.league,
        "later",
        KICKOFF + 180 * MINUTE,
        "Wrenfield Wanderers|Wrens",
        "Eastmere Athletic|Eastmere",
        window,
        "",
    );
    let search = Retrieval::new([existing, &later]);
    let contradictory_title = "Live Premier League Football: Eastmere Athletic";
    let mut evidence = case.evidence(KICKOFF + MINUTE);
    evidence.airings[0].title = contradictory_title.into();
    assert!(!search.wants_description(&description_input(&evidence.airings[0])));
    assert!(!matches!(
        search.find(
            contradictory_title,
            None,
            "",
            case.channel,
            Some(pair),
            KICKOFF
        ),
        Match::Unique(..)
    ));
    let roundup = "Thornwick United at Calderby Rovers, followed by Wrens at Eastmere";
    assert!(!matches!(
        search.find(title, None, "", case.channel, Some(roundup), KICKOFF),
        Match::Unique(..)
    ));
}

#[test]
fn only_premier_league_ships_an_early_allowance() {
    use iptv_core::sports::leagues::LEAGUES;

    let allowances: Vec<_> = LEAGUES
        .iter()
        .filter_map(|league| {
            super::league_timing(league.key)
                .early_allowance
                .map(|seconds| (league.key, seconds.get()))
        })
        .collect();
    assert_eq!(allowances, [("premier-league", 60 * 60)]);
}

#[cfg(feature = "native")]
#[test]
fn premier_league_early_airings_agree_in_projection_recheck_and_backtest() {
    use super::backtest::{BacktestSchedule, eligible_event};
    use super::coverage::{backtest_airing, report_schedule_window};
    use super::league_timing;
    use super::retrieval::Retrieval;
    use iptv_core::sports::profile::ValidatedProfile;
    use std::collections::BTreeMap;

    let root = Case {
        xmltv_mark: "none",
        ..premier_league_case("early-timing")
    };
    let window = Interval::new(KICKOFF, KICKOFF + 120 * MINUTE).unwrap();
    let league = LeagueKey(root.league.into());
    let leagues = BTreeSet::from([league.clone()]);
    let padded = report_schedule_window(window, &leagues, league_timing);
    let covered = BTreeMap::from([(league, padded)]);
    let fixture = fixture_record(
        root.league,
        root.id,
        KICKOFF,
        root.away,
        root.home,
        padded,
        "",
    );
    let profile = ValidatedProfile::from_json(br#"{"schema":0,"rules":[]}"#)
        .unwrap()
        .bind(1, INCARNATION)
        .unwrap();
    let schedule = BacktestSchedule {
        window,
        covered: &covered,
        fixtures: std::slice::from_ref(&fixture.event),
    };
    let now = KICKOFF + MINUTE;

    {
        let retrieval = Retrieval::new([&fixture]);
        let mut mismatches = Vec::new();
        for (case, stop, category, expected) in [
            (
                Case {
                    id: "full-build-up",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                true,
            ),
            (
                Case {
                    id: "too-early",
                    offset: -61,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "interval-stop-exclusive",
                    offset: -60,
                    ..root
                },
                KICKOFF,
                None,
                false,
            ),
            (
                Case {
                    id: "half-hour-stop-at-kickoff",
                    offset: -17,
                    ..root
                },
                KICKOFF,
                None,
                false,
            ),
            (
                Case {
                    id: "interval-90-without-overlap",
                    offset: -90,
                    ..root
                },
                KICKOFF - 45 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "shift-plus-one",
                    channel: "Crown Sports Football +1",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "replay-aligned",
                    title: "Premier League Replay: Thornwick United v Calderby Rovers",
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "classics-pair",
                    title: "Premier League Classics: Thornwick United v Calderby Rovers",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "replay-early",
                    title: "Premier League Replay: Thornwick United v Calderby Rovers",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "repeat-early",
                    title: "Premier League Repeat: Thornwick United v Calderby Rovers",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "highlights-early",
                    title: "Premier League Highlights: Thornwick United v Calderby Rovers",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "replay-xmltv",
                    xmltv_mark: "replay",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "rival-title",
                    title: "FA Cup: Thornwick United v Calderby Rovers",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "rival-category",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                Some("EFL"),
                false,
            ),
            (
                Case {
                    id: "european-category",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                Some("UEFA Europa League"),
                false,
            ),
            (
                Case {
                    id: "only-one-club",
                    title: "Premier League: Thornwick United",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "short-late",
                    offset: 15,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                true,
            ),
            (
                Case {
                    id: "late",
                    offset: 16,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
            (
                Case {
                    id: "missing-stop",
                    scenario: "missing-stop",
                    offset: -60,
                    ..root
                },
                KICKOFF + 60 * MINUTE,
                None,
                false,
            ),
        ] {
            let evidence = || {
                let mut evidence = case.evidence_with_category(now, category);
                evidence.airings[0].to = stop;
                evidence
            };
            let snapshot = local::project_with_fixtures(
                evidence(),
                window,
                now,
                &retrieval,
                |_| true,
                |_| Ok::<_, Infallible>(false),
            )
            .unwrap()
            .0;
            let confirmed = snapshot
                .options
                .iter()
                .any(|option| option.option.status == WatchStatus::Confirmed);
            let rechecked = snapshot.options.iter().any(|option| {
                option.proof().is_ok_and(|proof| {
                    super::fixture_current(proof, &retrieval)
                        && local::recheck(
                            evidence(),
                            proof,
                            now,
                            false,
                            retrieval.timing(root.league),
                            false,
                        )
                        .is_ok()
                })
            });
            let explained = backtest_airing(&profile, schedule, &evidence().airings[0], &retrieval)
                .coverage
                .explained
                == 1;
            if (confirmed, rechecked, explained) != (expected, expected, expected) {
                mismatches.push((case.id, confirmed, rechecked, explained, expected));
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
        assert!(eligible_event(
            &fixture.event,
            window,
            padded,
            league_timing(root.league)
        ));
        let clipped = Interval::new(KICKOFF - 75 * MINUTE + 1, padded.end()).unwrap();
        assert!(!eligible_event(
            &fixture.event,
            window,
            clipped,
            league_timing(root.league)
        ));
    }
    assert_eq!(padded.start(), KICKOFF - 75 * MINUTE);
    assert_eq!(padded.end(), window.end() + 75 * MINUTE);
}

#[test]
fn premier_league_scoped_description_is_rechecked_against_the_refreshed_slate() {
    use super::retrieval::Retrieval;

    let case = Case {
        title: "Live Premier League Football",
        description: "Thornwick United meet Calderby Rovers. Later Eastmere Athletic meet Wrenfield Wanderers.",
        ..premier_league_case("description-refresh")
    };
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (_, observed) = case.fixtures(window);
    let first = &observed.records[0];
    let later = fixture_record(
        case.league,
        "later",
        KICKOFF + 180 * MINUTE,
        "Wrenfield Wanderers",
        "Eastmere Athletic",
        window,
        "",
    );
    let initial = Retrieval::new([first]);
    let snapshot = local::project_with_fixtures(
        case.evidence(now),
        window,
        now,
        &initial,
        |_| true,
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap()
    .0;
    let [choice] = snapshot.options.as_slice() else {
        panic!("expected one choice from the original slate");
    };
    assert_eq!(choice.option.status, WatchStatus::Confirmed);
    let proof = choice.proof().unwrap();
    assert!(super::fixture_current(proof, &initial));

    let refreshed = Retrieval::new(
        [first, &later]
            .into_iter()
            .filter(|record| super::fixture_recheck_candidate(record, proof)),
    );
    assert!(!super::fixture_current(proof, &refreshed));
}

#[cfg(feature = "native")]
#[test]
fn premier_league_scoped_description_does_not_explain_a_multi_listing() {
    use super::backtest::BacktestSchedule;
    use super::coverage::backtest_airing;
    use super::retrieval::Retrieval;
    use iptv_core::sports::profile::ValidatedProfile;
    use std::collections::BTreeMap;

    let case = Case {
        title: "Live Premier League Football",
        description: "Thornwick United v Calderby Rovers.",
        ..premier_league_case("description-multi-listing")
    };
    let now = KICKOFF + MINUTE;
    let window = Interval::new(now - DAY, now + DAY).unwrap();
    let (_, observed) = case.fixtures(window);
    let fixture = &observed.records[0];
    let retrieval = Retrieval::new([fixture]);
    let profile = ValidatedProfile::from_json(br#"{"schema":0,"rules":[]}"#)
        .unwrap()
        .bind(1, INCARNATION)
        .unwrap();
    let schedule = BacktestSchedule {
        window,
        covered: &BTreeMap::from([(fixture.event.league.clone(), window)]),
        fixtures: std::slice::from_ref(&fixture.event),
    };
    let mut evidence = case.evidence(now);
    let airing = &mut evidence.airings[0];
    assert_eq!(
        backtest_airing(&profile, schedule, airing, &retrieval)
            .coverage
            .explained,
        1
    );
    // Check backtest independently of the input's lazy description filter.
    airing.sub_title = Some("HD • Main feed".into());
    assert_eq!(
        backtest_airing(&profile, schedule, airing, &retrieval)
            .coverage
            .explained,
        0
    );
    let snapshot = local::project_with_fixtures(
        evidence,
        window,
        now,
        &retrieval,
        |_| true,
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap()
    .0;
    assert!(
        snapshot
            .options
            .iter()
            .all(|choice| choice.option.status != WatchStatus::Confirmed)
    );
}

#[test]
fn guide_candidate_corpus_matches_status_time_and_spoiler_rules() {
    use super::GuideCandidateReason::{LeagueOnly, StartsTooEarly, UnverifiedAiring};

    let corpus = include_str!("fixture_links/matching-candidates.tsv");
    for row in corpus.lines().skip(1) {
        let (case, expected) = row.rsplit_once('\t').unwrap();
        let case = Case::parse(case);
        let window = Interval::new(KICKOFF - 2 * DAY, KICKOFF + 2 * DAY).unwrap();
        let finished = case.scenario == "final-draw";
        let now = KICKOFF + if finished { 120 } else { 1 } * MINUTE;
        let (target, observed) = case.fixtures(window);
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let mut evidence = case.evidence(now);
        evidence.airings.retain_mut(|airing| {
            if !retrieval.wants_description(&description_input(airing)) {
                airing.description = None;
            }
            retrieval.retains_listing(
                &airing.title,
                airing.sub_title.as_deref(),
                &airing.category,
                airing.description.as_deref(),
                airing.from,
            )
        });
        let (mut snapshot, _) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            Vec::new(),
            &Default::default(),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
        let choices: Vec<_> = snapshot
            .options
            .iter()
            .filter(|choice| choice.option.event == target)
            .collect();

        let reason = match expected {
            "none" => {
                assert!(choices.is_empty(), "{}: {choices:?}", case.id);
                continue;
            }
            "confirmed" => {
                assert_eq!(choices.len(), 1, "{}", case.id);
                assert_eq!(
                    choices[0].option.status,
                    WatchStatus::Confirmed,
                    "{}",
                    case.id
                );
                assert_eq!(choices[0].guide_candidate_reason(), None, "{}", case.id);
                continue;
            }
            "league-only" => LeagueOnly,
            "too-early" => StartsTooEarly,
            "unverified" => UnverifiedAiring,
            _ => panic!("unknown candidate expectation for {}", case.id),
        };
        assert_eq!(choices.len(), 1, "{}", case.id);
        let choice = choices[0];
        assert_eq!(choice.option.status, WatchStatus::Possible, "{}", case.id);
        assert!(!choice.proof().unwrap().initially_confirmed, "{}", case.id);
        assert_eq!(choice.guide_candidate_reason(), Some(reason), "{}", case.id);
        assert_eq!(choice.option.airing.start(), case.start(), "{}", case.id);
        assert_eq!(
            choice.listing_title(),
            (!finished).then_some(case.title),
            "{}",
            case.id
        );
        if case.scenario == "simultaneous-description" {
            assert_eq!(
                snapshot.options.len(),
                2,
                "each plausible fixture has a candidate"
            );
        }
    }
}

#[test]
fn guide_candidates_are_removed_by_verified_coverage_for_the_event_or_channel() {
    let case = Case {
        id: "guide-candidate-overlap",
        eligible: false,
        scenario: "simultaneous-description",
        league: "premier-league",
        away: "Calderby Rovers",
        home: "Thornwick United",
        channel: "Matchday Extra 2",
        title: "Live Premier League Football",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "",
        kickoff: KICKOFF,
        stop_offset: None,
    };
    let now = KICKOFF + MINUTE;
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    for verified_channel in [case.channel, "Meridian Sport 1"] {
        let (target, observed) = case.fixtures(window);
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let mut evidence = case.evidence(now);
        let verified = Case {
            id: "verified",
            channel: verified_channel,
            title: "Premier League: Thornwick United v Calderby Rovers",
            ..case
        };
        evidence.airings.extend(verified.evidence(now).airings);
        let (mut snapshot, _) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            Vec::new(),
            &Default::default(),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
        assert!(snapshot.options.iter().any(|choice| {
            choice.option.event == target && choice.option.status == WatchStatus::Confirmed
        }));
        let candidates: Vec<_> = snapshot
            .options
            .iter()
            .filter(|choice| choice.guide_candidate_reason().is_some())
            .collect();
        if verified_channel == case.channel {
            assert!(
                candidates.is_empty(),
                "the channel is busy with a verified fixture"
            );
        } else {
            let [choice] = candidates.as_slice() else {
                panic!("only the uncovered fixture should keep a candidate: {candidates:?}");
            };
            assert_ne!(choice.option.event, target);
        }
    }
}

#[test]
fn guide_candidate_survives_the_end_of_a_verified_listing() {
    let candidate = Case {
        id: "ongoing-guide-candidate",
        eligible: false,
        scenario: "ordinary",
        league: "premier-league",
        away: "Calderby Rovers",
        home: "Thornwick United",
        channel: "Matchday Extra 2",
        title: "Live Premier League Football",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "",
        kickoff: KICKOFF,
        stop_offset: None,
    };
    let short = Case {
        id: "short-verified-listing",
        channel: "Meridian Sport 1",
        title: "Premier League: Thornwick United v Calderby Rovers",
        stop_offset: Some(20),
        ..candidate
    };
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    for (elapsed, can_watch_live) in [(19, true), (20, false), (30, false)] {
        let now = KICKOFF + elapsed * MINUTE;
        let (target, observed) = candidate.fixtures(window);
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let mut evidence = candidate.evidence(now);
        evidence.airings.extend(short.evidence(now).airings);
        let (mut snapshot, _) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            Vec::new(),
            &Default::default(),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
        let verified = snapshot
            .options
            .iter()
            .find(|choice| {
                choice.option.event == target && choice.option.status == WatchStatus::Confirmed
            })
            .expect("the ended listing still has fresh verified evidence");
        assert_eq!(verified.option.confirms_live(&target, now), can_watch_live);
        let ongoing_candidate = snapshot.options.iter().any(|choice| {
            choice.option.event == target
                && choice.option.airing.contains(now)
                && choice.guide_candidate_reason() == Some(super::GuideCandidateReason::LeagueOnly)
        });
        assert_eq!(
            ongoing_candidate, !can_watch_live,
            "elapsed minutes: {elapsed}"
        );
    }
}

#[test]
fn final_keeps_an_ended_archive_candidate_when_a_verified_listing_is_still_on_air() {
    let candidate = Case {
        id: "ended-archive-candidate",
        eligible: false,
        scenario: "final-draw",
        league: "premier-league",
        away: "Calderby Rovers",
        home: "Thornwick United",
        channel: "Meridian Sport 1",
        title: "Live Premier League Football",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "Premier League",
        kickoff: KICKOFF,
        stop_offset: Some(120),
    };
    let linear = Case {
        id: "long-linear-listing",
        channel: "Pinnacle Network",
        title: "Premier League: Thornwick United v Calderby Rovers",
        stop_offset: Some(150),
        ..candidate
    };
    let now = KICKOFF + 125 * MINUTE;
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let (target, observed) = candidate.fixtures(window);
    let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
    let mut evidence = candidate.evidence(now);
    evidence.airings.extend(linear.evidence(now).airings);
    let (mut snapshot, _) = super::project_guide(
        evidence,
        window,
        now,
        &retrieval,
        Vec::new(),
        &Default::default(),
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();
    super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);

    assert!(snapshot.options.iter().any(|choice| {
        choice.option.confirms_live(&target, now) && choice.option.name == linear.channel
    }));
    let replay = snapshot
        .options
        .iter()
        .find(|choice| {
            choice.option.event == target
                && choice.option.name == candidate.channel
                && choice.guide_candidate_reason() == Some(super::GuideCandidateReason::LeagueOnly)
        })
        .expect("the archive candidate survives the overlapping linear listing");
    assert_eq!(replay.option.airing.end(), KICKOFF + 120 * MINUTE);
    assert_eq!(replay.listing_title(), None);
}

#[test]
fn replay_subtitles_exclude_guide_candidates() {
    let case = include_str!("fixture_links/matching-candidates.tsv")
        .lines()
        .find(|line| line.starts_with("league-only\t"))
        .and_then(|line| line.rsplit_once('\t'))
        .map(|(case, _)| Case::parse(case))
        .unwrap();
    let now = KICKOFF + MINUTE;
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let mut exposed = Vec::new();
    for subtitle in [
        "Main feed",
        "Classics",
        "Archives",
        "Repeat",
        "Delayed",
        "Tape",
    ] {
        let (target, observed) = case.fixtures(window);
        let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
        let mut evidence = case.evidence(now);
        evidence.airings[0].sub_title = Some(subtitle.into());
        let (mut snapshot, _) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            Vec::new(),
            &Default::default(),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap();
        super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
        let listed = snapshot
            .options
            .iter()
            .any(|choice| choice.option.event == target);
        if subtitle == "Main feed" {
            assert!(listed, "ordinary feed subtitle should retain the candidate");
        } else if listed {
            exposed.push(subtitle);
        }
    }
    assert!(
        exposed.is_empty(),
        "replay subtitles offered as candidates: {exposed:?}"
    );
}

#[test]
fn guide_cup_fixture_is_never_a_league_watch_option() {
    let now = KICKOFF + MINUTE;
    let window = Interval::new(KICKOFF - DAY, KICKOFF + DAY).unwrap();
    let case = Case {
        id: "guide-cup",
        eligible: false,
        scenario: "ordinary",
        league: "premier-league",
        away: "West Halden United",
        home: "Thornwick United",
        channel: "Meridian Sport 2",
        title: "FA Cup: West Halden United v Pennyford Town",
        description: "",
        offset: 0,
        xmltv_mark: "live",
        known_failure: "",
        category: "FA Cup",
        kickoff: KICKOFF,
        stop_offset: None,
    };
    let (_, observed) = case.fixtures(window);
    let retrieval = super::retrieval::Retrieval::new(observed.fresh_records());
    assert!(retrieval.retains_listing(case.title, None, case.category, None, case.start()));
    let mut evidence = case.evidence(now);
    let team = iptv_core::sports::TeamKey::fixture("espn", "soccer", case.league, "991003");
    evidence
        .follows
        .push(iptv_library::inspection::SportsPreference::Team(
            team.0.clone(),
        ));
    let (mut snapshot, _) = super::project_guide(
        evidence,
        window,
        now,
        &retrieval,
        Vec::new(),
        &Default::default(),
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();
    super::finish_snapshot(&mut snapshot, observed, Vec::new(), now);
    assert_eq!(
        snapshot.events.len(),
        1,
        "only the scheduled league fixture"
    );
    assert!(snapshot.options.is_empty());
    let [cup] = snapshot.guide_cup_airings(&team) else {
        panic!("the followed club should get its guide cup airing");
    };
    assert_eq!(cup.competition, "FA Cup");
    assert_eq!(cup.title, case.title);
    assert_eq!(cup.channel.channel, case.channel);
    assert_eq!(cup.airing.start(), case.start());
}

#[test]
fn both_team_feeds_confirm_the_same_game_from_long_live_listings() {
    let mut case = cases(CORPUS).find(|case| case.id == "suffix-live").unwrap();
    case.stop_offset = Some(210);
    case.channel = "US | NBA Northport";
    let window = Interval::new(case.kickoff - DAY, case.kickoff + DAY).unwrap();
    let now = case.kickoff + 128 * MINUTE;
    let (target, observed) = case.fixtures(window);
    let mut evidence = case.evidence(now);
    case.channel = "US | NBA Lake City";
    let other = case.evidence(now);
    evidence.channels.extend(other.channels);
    evidence.airings.extend(other.airings);
    for (i, (c, a)) in evidence
        .channels
        .iter_mut()
        .zip(&mut evidence.airings)
        .enumerate()
    {
        c.group_name = Some("USA | NBA".into());
        c.occupied.push(iptv_library::inspection::TimeWindow {
            from: a.from,
            to: a.to,
        });
        a.station.as_mut().unwrap().epg_channel = format!("demo-{i}");
        c.epg_id = Some(format!("demo-{i}"));
    }
    let search = super::retrieval::Retrieval::new(observed.fresh_records());
    assert!(search.retains_listing(case.title, None, "", None, case.kickoff));
    let games = fixture_links::broadcasters::games(&observed, now);
    let (mut snapshot, hints) = super::project_guide(
        evidence,
        window,
        now,
        &search,
        games,
        &Default::default(),
        |_| Ok::<_, Infallible>(false),
    )
    .unwrap();
    snapshot.fixture_approvals =
        fixture_links::pending_automatic_approvals(&snapshot, &observed, now);
    super::finish_snapshot(&mut snapshot, observed, hints, now);
    let key = snapshot.links.canonical(&target).unwrap_or(&target);
    assert_eq!(
        snapshot
            .options
            .iter()
            .filter(|c| c.option.confirms_live(key, now))
            .count(),
        2
    );
}
