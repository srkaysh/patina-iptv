use crate::live::Identity;
use crate::sports::{EventStatus, Interval, Team};

use super::*;

const TWO_HOURS: i64 = 2 * 60 * 60;

#[test]
fn frozen_watch_corpus_meets_precision_and_recovery_gates() {
    let mut known_eligible = 0;
    let mut known_abstentions = 0;
    let mut recovered = 0;
    for line in include_str!("../watch-corpus.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
    {
        let (label, event, mut evidence, expected) = corpus_case(line);
        let now = event.interval.expect("corpus fixtures are timed").start();
        evidence.option.status = classify(&event, &evidence, now);
        if expected == WatchStatus::Confirmed {
            known_eligible += 1;
            recovered += usize::from(evidence.option.confirms_live(&event.key, now));
        } else {
            known_abstentions += 1;
            assert!(!evidence.option.confirms_live(&event.key, now), "{label}");
            if expected == WatchStatus::Possible {
                assert!(
                    matches!(
                        evidence.option.status,
                        WatchStatus::Possible | WatchStatus::Restricted
                    ),
                    "{label}: unexpected abstention {:?}",
                    evidence.option.status,
                );
            } else {
                assert_eq!(evidence.option.status, expected, "{label}");
            }
        }
    }
    assert!(known_eligible >= 24 && known_abstentions >= 24);
    assert!(
        recovered * 100 >= known_eligible * 90,
        "recovered {recovered}/{known_eligible}"
    );
}

fn corpus_case(line: &str) -> (&str, Event, Evidence, WatchStatus) {
    let columns: Vec<_> = line.split('|').collect();
    let [
        label,
        event,
        league,
        pair,
        start,
        identity,
        listed_offset,
        station,
        kind,
        timing,
        expiry,
        access,
        source,
        incarnation,
        channel,
        expected,
    ] = columns[..]
    else {
        panic!("invalid frozen corpus case: {line}");
    };
    let start = parse_seconds(start);
    let listing_start = start + parse_seconds(listed_offset);
    let (first, second) = pair.split_once(',').expect("corpus event has two teams");
    let event = Event {
        key: EventKey(event.into()),
        league: LeagueKey(league.into()),
        participants: [first, second]
            .map(|team| Team {
                key: TeamKey(team.into()),
                name: team.into(),
                initials: String::new(),
                short_name: None,
            })
            .to_vec(),
        interval: Interval::new(start, start + TWO_HOURS),
        status: EventStatus::Live,
        scores: None,
    };
    let option = WatchOption {
        event: event.key.clone(),
        channel: Identity {
            source: source.parse().expect("generated fixture source id"),
            incarnation: incarnation.into(),
            channel: channel.into(),
        },
        airing: Interval::new(listing_start, listing_start + TWO_HOURS)
            .expect("positive listing duration"),
        revision: "generated-guide-1".into(),
        name: channel.into(),
        status: WatchStatus::Possible,
    };
    let evidence = Evidence {
        option,
        station: match station {
            "verified" => StationTrust::Verified,
            "uncertain" => StationTrust::Uncertain,
            "conflict" => StationTrust::Conflicting,
            "no-guide" => StationTrust::NoGuide,
            value => panic!("unknown station {value} in {label}"),
        },
        identity: corpus_identity(identity),
        kind: match kind {
            "live" => AiringKind::FirstRun,
            "replay" => AiringKind::Replay,
            "studio" => AiringKind::Studio,
            "placeholder" => AiringKind::Placeholder,
            "unknown" => AiringKind::Unknown,
            value => panic!("unknown kind {value} in {label}"),
        },
        timing: match timing {
            "explicit" => TimingTrust::Verified,
            "inferred" => TimingTrust::Inferred,
            value => panic!("unknown timing {value} in {label}"),
        },
        fresh_until: (expiry != "none").then(|| start + parse_seconds(expiry)),
        access: match access {
            "allow" => Access::Eligible,
            "deny" => Access::Restricted,
            value => panic!("unknown access {value} in {label}"),
        },
    };
    let expected = match expected {
        "confirmed" => WatchStatus::Confirmed,
        "possible" => WatchStatus::Possible,
        "stale" => WatchStatus::Stale,
        "restricted" => WatchStatus::Restricted,
        value => panic!("unknown expected status {value} in {label}"),
    };
    (label, event, evidence, expected)
}

fn corpus_identity(identity: &str) -> AiringIdentity {
    if let Some(key) = identity.strip_prefix('=') {
        AiringIdentity::Explicit(EventKey(key.into()))
    } else if let Some((league, pair)) = identity.split_once(':') {
        let (a, b) = pair.split_once(',').expect("two airing participants");
        AiringIdentity::Participants {
            league: LeagueKey(league.into()),
            teams: [TeamKey(a.into()), TeamKey(b.into())],
        }
    } else {
        match identity {
            "?" => AiringIdentity::Unknown,
            "!" => AiringIdentity::Conflicting,
            other => panic!("unknown identity {other}"),
        }
    }
}

fn parse_seconds(value: &str) -> i64 {
    value.parse().expect("valid fixture time in seconds")
}

#[test]
fn automatic_live_watch_is_half_open_and_event_scoped() {
    let line = include_str!("../watch-corpus.tsv")
        .lines()
        .find(|line| !line.starts_with('#'))
        .expect("a generated observation");
    let (_, event, mut evidence, _) = corpus_case(line);
    let airing = evidence.option.airing;
    evidence.option.status = classify(&event, &evidence, airing.start());
    assert!(evidence.option.confirms_live(&event.key, airing.start()));
    assert!(
        !evidence
            .option
            .confirms_live(&event.key, airing.start() - 1)
    );
    assert!(!evidence.option.confirms_live(&event.key, airing.end()));
    assert!(
        !evidence
            .option
            .confirms_live(&EventKey("other".into()), airing.start())
    );
}

#[test]
fn canceled_and_postponed_fixtures_revoke_admission() {
    let line = include_str!("../watch-corpus.tsv")
        .lines()
        .find(|line| !line.starts_with('#'))
        .expect("a generated observation");
    let (_, mut event, evidence, _) = corpus_case(line);
    for status in [EventStatus::Canceled, EventStatus::Postponed] {
        event.status = status;
        assert_eq!(
            classify(&event, &evidence, evidence.option.airing.start()),
            WatchStatus::Restricted,
        );
    }
}

#[test]
fn only_a_called_off_game_revokes_admission_whatever_the_other_statuses() {
    // Characterizes the called-off test in `classify` for every status
    // before the status sets move to `EventStatus` (logic plan wave 2).
    let line = include_str!("../watch-corpus.tsv")
        .lines()
        .find(|line| !line.starts_with('#'))
        .expect("a generated observation");
    let (_, mut event, evidence, _) = corpus_case(line);
    for (status, revoked) in [
        (EventStatus::Scheduled, false),
        (EventStatus::Live, false),
        (EventStatus::Final, false),
        (EventStatus::Unknown, false),
        (EventStatus::Postponed, true),
        (EventStatus::Canceled, true),
    ] {
        event.status = status;
        assert_eq!(
            classify(&event, &evidence, evidence.option.airing.start()) == WatchStatus::Restricted,
            revoked,
            "{status:?}"
        );
    }
}

#[test]
fn listings_on_the_half_hour_before_kickoff_match_and_later_or_earlier_ones_do_not() {
    const HALF: i64 = 30 * 60;
    let on_the_hour = 1_800_000_000 - 1_800_000_000 % HALF;
    let minutes = |count: i64| on_the_hour + count * 60;
    // 4:05 and 1:25 kickoffs listed on the half hour before them.
    assert!(kickoff_aligned(minutes(5), on_the_hour));
    assert!(kickoff_aligned(minutes(25), on_the_hour));
    assert!(kickoff_aligned(minutes(55), minutes(30)));
    // Within the usual allowance either way.
    assert!(kickoff_aligned(minutes(25), minutes(30)));
    assert!(kickoff_aligned(on_the_hour, minutes(15)));
    // Half an hour or more early is another program (a pregame show).
    assert!(!kickoff_aligned(minutes(30), on_the_hour));
    assert!(!kickoff_aligned(minutes(40), on_the_hour));
    // Off the half hour, the usual allowance applies.
    assert!(!kickoff_aligned(minutes(25), minutes(2)));
    // A listing after kickoff gets no extra room.
    assert!(!kickoff_aligned(on_the_hour, minutes(20)));
}

#[test]
fn a_fixture_kicking_off_at_25_past_confirms_its_listing_on_the_hour() {
    const HALF: i64 = 30 * 60;
    let (event, evidence) = include_str!("../watch-corpus.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(corpus_case)
        .find(|(_, event, evidence, expected)| {
            *expected == WatchStatus::Confirmed
                && classify_fixture_airing(event, evidence, evidence.option.airing.start())
                    == WatchStatus::Confirmed
        })
        .map(|(_, event, evidence, _)| (event, evidence))
        .expect("a confirmed generated observation");
    let listed = 1_800_000_000 - 1_800_000_000 % HALF;
    let place = |kickoff_minutes: i64, listing: i64| {
        let mut event = event.clone();
        let mut evidence = evidence.clone();
        let kickoff = listed + kickoff_minutes * 60;
        event.interval = Some(Interval::new(kickoff, kickoff + 3 * 3_600).unwrap());
        evidence.option.airing = Interval::new(listing, listing + 4 * 3_600).unwrap();
        evidence.fresh_until = Some(kickoff + 3_600);
        classify_fixture_airing(&event, &evidence, kickoff + 60)
    };
    assert_eq!(place(25, listed), WatchStatus::Confirmed);
    assert_eq!(place(5, listed), WatchStatus::Confirmed);
    assert_eq!(place(35, listed), WatchStatus::Possible);
    assert_eq!(place(25, listed + 7 * 60), WatchStatus::Possible);
}
#[test]
fn distant_half_hour_listing_does_not_overflow_kickoff_alignment() {
    let far = 9_000_000_000_000_000_000;
    assert!(!kickoff_aligned(far, -far));
    assert!(!kickoff_aligned(-far, far));
    assert!(kickoff_aligned(i64::MAX, i64::MAX - 1));
}
